//! Rule-router seat proposals for `SEATS_NEEDED`.
//!
//! The dispatcher judges only the tier; vendor, model, effort level, and the
//! ready-to-run `wefton agent spawn --seat ...` command come from the rule
//! router (`wefton_dispatcher_rules::route`), never from dispatcher words.
//! The host opens nothing.

use super::{SessionCoordinator, seat_start};
use std::collections::{BTreeMap, BTreeSet};
use std::time::UNIX_EPOCH;
use wefton_contracts::launch_answer::normalize_choice;
use wefton_contracts::review_choice::StoredAnswer;
use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
use wefton_dispatcher_rules::difficulty::Tier;
use wefton_dispatcher_rules::route::{
    CatalogHold, CatalogModel, RouteOutcome, is_agy_claude, is_placeholder, reviewer_effort_tier,
    reviewer_for, route, route_effort, usable,
};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::models::ModelService;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::sessions::{SeatProposal, SeatProposalOutcome, SeatsNeededPlan};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_usage::runtime_holds::{HoldKind, RuntimeHold};

/// Matches `SEAT_WAIT_MS` in `crates/review/src/review_assign/lifecycle.rs`.
const BETTER_REVIEWER_WAIT_MS: u64 = 10 * 60 * 1000;
const SAME_VENDOR_NOTE: &str = "no other vendor can start; same-vendor reviewer proposed";
const UNKNOWN_REVIEWER_MAKER_NOTE: &str =
    "no reviewer from a known other maker can start; reviewer maker is not known";
const UNKNOWN_WORKER_MAKER_NOTE: &str = "worker maker is not known; cannot confirm another vendor";
const UNKNOWN_BOTH_MAKERS_NOTE: &str =
    "no reviewer from a known other maker can start; worker and reviewer makers are not known";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MakerRelation {
    Same,
    Different,
    NotKnown,
}

fn maker_relation(worker: &Vendor, candidate: &Vendor) -> MakerRelation {
    if worker.is_unknown() || candidate.is_unknown() {
        MakerRelation::NotKnown
    } else if Vendor::differs(worker, candidate) {
        MakerRelation::Different
    } else {
        MakerRelation::Same
    }
}

fn can_start_reviewer(tier: Tier, row: &CatalogModel) -> bool {
    usable(row) && route_effort(reviewer_effort_tier(tier), row).is_some()
}

fn str_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn canonical_role(role: &str) -> &str {
    if role == "engineer" { "worker" } else { role }
}

/// Named after the task: two tasks that wait at once never ask for one name.
fn next_seat_name(role: &str, task_id: &str, used: &mut BTreeSet<String>) -> String {
    let unique_tag = task_id
        .strip_prefix("task_")
        .filter(|tag| tag.len() == 32 && tag.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let mut rev_tag: String = unique_tag
        .unwrap_or(task_id)
        .chars()
        .rev()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(if unique_tag.is_some() { 32 } else { 6 })
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let tag: String = rev_tag.chars().rev().collect();
    rev_tag.clear();
    let tag = if tag.is_empty() { "x" } else { tag.as_str() };
    let prefix = format!("{}-{tag}", canonical_role(role).to_ascii_lowercase());
    for i in 1..=10_000u32 {
        let candidate = format!("{prefix}-{i}");
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{prefix}-next")
}

pub(super) fn spawn_command(
    project_id: &str,
    spawn_actor: &str,
    name: &str,
    role: &str,
    runtime: &str,
    model: &str,
    effort: Option<&str>,
) -> String {
    let role = canonical_role(role);
    let mut cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
        .arg("--seat")
        .flag("project", project_id)
        .flag("actor", spawn_actor)
        .flag("name", name)
        .flag("role", role)
        .flag("runtime", runtime)
        .flag("model", model);
    if let Some(level) = effort.filter(|e| !e.is_empty()) {
        cmd = cmd.flag("effort", level);
    }
    cmd.to_string()
}

fn short_reason(reason: &str) -> String {
    let en = reason.split_once(" / ").map_or(reason, |(left, _)| left);
    seat_start::single_line(en)
}

fn bump_load(catalog: &mut [CatalogModel], runtime: &str, model: &str) {
    for row in catalog.iter_mut() {
        if row.runtime == runtime && row.model == model {
            row.load_count = row.load_count.saturating_add(1);
        }
    }
}

fn fallback_catalog(
    coordinator: &SessionCoordinator,
    project_id: &str,
) -> Result<Option<Vec<CatalogModel>>, WeftonError> {
    let policy = match coordinator._services.spawn_model_policy() {
        Ok(policy) => policy,
        Err(err) if matches!(err.code, ErrorCode::Unsupported | ErrorCode::NotFound) => {
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    let now_ms = coordinator
        ._clock
        .now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    let holds = wefton_usage::runtime_holds::peek_all(coordinator._store.store(), now_ms)
        .unwrap_or_default();
    let mut loads = BTreeMap::<String, u64>::new();
    if let Ok(roster) = coordinator._services.roster(project_id) {
        for binding in roster {
            if binding.current_turn.is_some() {
                let rt = wefton_contracts::runtime_list::aliases::canonical_runtime_id(
                    &binding.runtime_or_route_id,
                );
                *loads.entry(rt).or_default() += 1;
            }
        }
    }
    let rows = policy
        .catalog
        .into_iter()
        .map(|entry| {
            let runtime =
                wefton_contracts::runtime_list::aliases::canonical_runtime_id(&entry.runtime);
            let blocked = holds.iter().any(|h| {
                h.pool() == runtime
                    && (h.quota_group() == "default"
                        || h.quota_group() == entry.model
                        || entry.cli_id.as_deref() == Some(h.quota_group()))
            });
            CatalogModel {
                is_main_model: wefton_contracts::runtime_list::aliases::launch_default_model(
                    &runtime,
                ) == Some(entry.model.as_str()),
                available: !is_placeholder(&entry.model),
                class: entry.tier.clone(),
                load_count: loads.get(&runtime).copied().unwrap_or(0),
                blocked_hours_left: None,
                effort_required: false,
                quota_pct: None,
                hold: blocked.then(|| CatalogHold {
                    exhausted: false,
                    reason: "runtime hold active / 執行環境暫停中".to_owned(),
                }),
                cost_rank: 2,
                pace_allowance: None,
                pace_hours_left: None,
                pace_remaining: None,
                pace_window: None,
                pace_unknown_why: None,
                runtime,
                model: entry.model,
                efforts: entry.efforts,
            }
        })
        .collect();
    Ok(Some(rows))
}

struct WindowHold {
    runtime: String,
    group: String,
    until_ms: Option<u64>,
    exhausted: bool,
}

struct HoldSnapshot {
    now_ms: u64,
    holds: Vec<RuntimeHold>,
    windows: Vec<WindowHold>,
    accounts_by_runtime: BTreeMap<String, Vec<(String, String)>>,
    wires: BTreeMap<(String, String), Option<String>>,
}

struct RowHoldInfo {
    free_at_ms: Option<u64>,
    saw_quota: bool,
    saw_rate: bool,
}

fn group_matches(group: &str, model: &str, wire: Option<&str>) -> bool {
    if group == "default" {
        return true;
    }
    let norm_group = normalize_choice(group);
    model == group
        || wire == Some(group)
        || normalize_choice(model) == norm_group
        || wire.is_some_and(|w| normalize_choice(w) == norm_group)
}

fn pool_hold_state(
    snapshot: &HoldSnapshot,
    pool_ids: &[&str],
    window_runtime: Option<&str>,
    model: &str,
    wire: Option<&str>,
) -> (bool, Option<u64>, bool, bool, bool) {
    let (mut blocked, mut max_end, mut unknown, mut saw_quota, mut saw_rate) =
        (false, None::<u64>, false, false, false);
    let mut record = |deadline: Option<u64>| {
        blocked = true;
        match deadline {
            Some(ms) if ms > snapshot.now_ms => max_end = Some(max_end.map_or(ms, |c| c.max(ms))),
            Some(_) => {}
            None => unknown = true,
        }
    };
    for hold in &snapshot.holds {
        if !pool_ids.contains(&hold.pool()) || !group_matches(hold.quota_group(), model, wire) {
            continue;
        }
        match hold.kind {
            HoldKind::Quota { reset_at } => {
                saw_quota = true;
                record(reset_at);
            }
            HoldKind::Rate {
                next_eligible,
                retry_after,
                ..
            } => {
                saw_rate = true;
                record(Some(next_eligible.max(retry_after.unwrap_or(0))));
            }
        }
    }
    if let Some(rt) = window_runtime {
        for w in &snapshot.windows {
            if w.runtime == rt && group_matches(&w.group, model, wire) {
                saw_quota |= w.exhausted;
                record(w.until_ms);
            }
        }
    }
    (blocked, max_end, unknown, saw_quota, saw_rate)
}

fn row_hold_info(snapshot: &HoldSnapshot, row: &CatalogModel) -> RowHoldInfo {
    let wire = snapshot
        .wires
        .get(&(row.runtime.clone(), row.model.clone()))
        .and_then(|w| w.as_deref());
    let (_, rt_end, rt_unknown, mut saw_quota, mut saw_rate) = pool_hold_state(
        snapshot,
        &[row.runtime.as_str()],
        Some(row.runtime.as_str()),
        &row.model,
        wire,
    );
    let accounts = snapshot
        .accounts_by_runtime
        .get(&row.runtime)
        .map_or(&[][..], Vec::as_slice);
    let mut acc_end = None;
    let mut account_can_start = accounts.is_empty();
    for (pool, legacy) in accounts {
        let (blocked, end, unknown, quota, rate) = pool_hold_state(
            snapshot,
            &[pool.as_str(), legacy.as_str()],
            None,
            &row.model,
            wire,
        );
        if !blocked {
            account_can_start = true;
            break;
        }
        saw_quota |= quota;
        saw_rate |= rate;
        if !unknown && let Some(ms) = end {
            acc_end = Some(acc_end.map_or(ms, |c: u64| c.min(ms)));
        }
    }
    if account_can_start {
        acc_end = None;
    }
    let free_at_ms = if rt_unknown || (!account_can_start && acc_end.is_none()) {
        None
    } else {
        match (rt_end, acc_end) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    };
    RowHoldInfo {
        free_at_ms,
        saw_quota,
        saw_rate,
    }
}

fn load_hold_snapshot(
    coordinator: &SessionCoordinator,
    project_id: &str,
    catalog: &[CatalogModel],
) -> HoldSnapshot {
    let now = coordinator._clock.now();
    let now_ms = now
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    let holds = wefton_usage::runtime_holds::peek_all(coordinator._store.store(), now_ms)
        .unwrap_or_default();
    let mut accounts_by_runtime = BTreeMap::new();
    let mut wires = BTreeMap::new();
    for r in catalog {
        if !accounts_by_runtime.contains_key(&r.runtime) {
            let mut list = Vec::new();
            if let Ok(accounts) =
                wefton_usage::vendor_accounts::ordered(coordinator._store.store(), &r.runtime)
            {
                for acc in accounts {
                    if let Ok(pool) =
                        wefton_usage::vendor_accounts::account_pool(&r.runtime, &acc.label)
                    {
                        list.push((pool, format!("{}#{}", r.runtime, acc.label)));
                    }
                }
            }
            accounts_by_runtime.insert(r.runtime.clone(), list);
        }
        wires
            .entry((r.runtime.clone(), r.model.clone()))
            .or_insert_with(|| {
                super::model_check::resolve_turn_model(
                    coordinator._services.as_ref(),
                    &r.runtime,
                    Some(&r.model),
                )
                .map(|id| id.as_str().to_owned())
            });
    }
    let mut windows = Vec::new();
    if let Ok(limits) = coordinator._services.effective_project_limits(project_id) {
        let usage_section = match &limits {
            JsonValue::Object(map) => map.get("usage"),
            _ => None,
        };
        if let Ok(settings) =
            wefton_usage_rules::pacing_settings::resolve_usage_settings(usage_section)
            && let Ok(bindings) = coordinator._services.bindings(project_id)
            && let Ok(rows) = wefton_usage::quota_summary::routing_windows(
                coordinator._store.clone(),
                &bindings,
                &settings,
                now,
            )
        {
            use wefton_usage_rules::default_pools::HoldReason;
            for window in rows {
                let Some(hold) = window.hold else {
                    continue;
                };
                let row = window.reading;
                let runtime = wefton_contracts::runtime_list::aliases::canonical_runtime_id(
                    &row.quota.runtime_or_route_id,
                );
                let group = row
                    .quota
                    .model_scope
                    .unwrap_or_else(|| "default".to_owned());
                let until_ms = hold
                    .until
                    .and_then(|r| r.duration_since(UNIX_EPOCH).ok())
                    .and_then(|d| u64::try_from(d.as_millis()).ok());
                windows.push(WindowHold {
                    runtime,
                    group,
                    until_ms,
                    exhausted: hold.reason == HoldReason::Exhausted,
                });
            }
        }
    }
    HoldSnapshot {
        now_ms,
        holds,
        windows,
        accounts_by_runtime,
        wires,
    }
}

fn soon_better_reviewer_ms(
    snapshot: &HoldSnapshot,
    worker_vendor: &Vendor,
    catalog: &[CatalogModel],
    tier: Tier,
) -> Option<u64> {
    if worker_vendor.is_unknown() {
        return None;
    }
    let soonest = catalog
        .iter()
        .filter(|r| {
            r.available
                && !usable(r)
                && !is_placeholder(&r.model)
                && route_effort(reviewer_effort_tier(tier), r).is_some()
                && maker_relation(
                    worker_vendor,
                    &vendor_of_runtime_model(&r.runtime, &r.model),
                ) == MakerRelation::Different
        })
        .filter_map(|r| row_hold_info(snapshot, r).free_at_ms)
        .filter(|&ms| ms > snapshot.now_ms)
        .min()?;
    (soonest.saturating_sub(snapshot.now_ms) <= BETTER_REVIEWER_WAIT_MS).then_some(soonest)
}

fn hold_summary(
    snapshot: &HoldSnapshot,
    catalog: &[CatalogModel],
    tier: Tier,
    for_reviewer: bool,
) -> (Option<String>, Option<&'static str>) {
    let (mut saw_quota, mut saw_rate, mut first) = (false, false, None::<u64>);
    for row in catalog
        .iter()
        .filter(|r| r.available && !is_placeholder(&r.model) && !usable(r))
    {
        let eligible = if for_reviewer {
            route_effort(reviewer_effort_tier(tier), row).is_some()
        } else {
            !is_agy_claude(row) && route_effort(tier, row).is_some()
        };
        if !eligible {
            continue;
        }
        let info = row_hold_info(snapshot, row);
        saw_quota |= info.saw_quota;
        saw_rate |= info.saw_rate;
        if let Some(ms) = info.free_at_ms.filter(|&ms| ms > snapshot.now_ms) {
            first = Some(first.map_or(ms, |c| c.min(ms)));
        }
    }
    let cause = match (saw_quota, saw_rate) {
        (true, true) => Some("quota used up / runtime held"),
        (true, false) => Some("quota used up"),
        (false, true) => Some("runtime held"),
        (false, false) => None,
    };
    (first.map(seat_start::format_utc_iso_ms), cause)
}

fn hold_outcome(
    coordinator: &SessionCoordinator,
    project_id: &str,
    catalog: &[CatalogModel],
    tier: Tier,
    reason: &str,
    for_reviewer: bool,
) -> SeatProposalOutcome {
    let base = short_reason(reason);
    let snapshot = load_hold_snapshot(coordinator, project_id, catalog);
    let (ends_at, cause) = hold_summary(&snapshot, catalog, tier, for_reviewer);
    let lower = base.to_ascii_lowercase();
    let reason = match cause {
        Some(c) if !lower.contains("quota") && !lower.contains("rate") => {
            format!("{base}: {c}")
        }
        _ => base,
    };
    SeatProposalOutcome::Hold { reason, ends_at }
}

struct ReviewerChoice {
    outcome: RouteOutcome,
    note: Option<String>,
}

fn plan_reviewer(
    tier: Tier,
    reference_worker: Option<(&str, &str)>,
    reviewer_catalog: &[CatalogModel],
    soon_better_at_ms: impl FnOnce(&Vendor) -> Option<u64>,
) -> ReviewerChoice {
    // Only candidates that can start now (class, allowed effort, hold, quota,
    // signed in) reach the router.
    let startable: Vec<CatalogModel> = reviewer_catalog
        .iter()
        .filter(|row| can_start_reviewer(tier, row))
        .cloned()
        .collect();
    let maker_of = |row: &CatalogModel| vendor_of_runtime_model(&row.runtime, &row.model);
    let Some((w_rt, w_model)) = reference_worker else {
        // A reviewer whose maker is not known comes only when nobody else can.
        let (known, unknown): (Vec<_>, Vec<_>) = startable
            .into_iter()
            .partition(|row| !maker_of(row).is_unknown());
        let bucket = if known.is_empty() { unknown } else { known };
        return ReviewerChoice {
            outcome: reviewer_for(tier, "", "", &bucket, false, StoredAnswer::Yes),
            note: None,
        };
    };
    let worker_vendor = vendor_of_runtime_model(w_rt, w_model);
    let (mut different, mut same) = (Vec::new(), Vec::new());
    // `unsure`: the reviewer's maker is known, the worker's is not.
    let (mut unsure, mut unknown) = (Vec::new(), Vec::new());
    for row in startable {
        let maker = maker_of(&row);
        match maker_relation(&worker_vendor, &maker) {
            MakerRelation::Different => different.push(row),
            MakerRelation::Same => same.push(row),
            MakerRelation::NotKnown if !maker.is_unknown() => unsure.push(row),
            MakerRelation::NotKnown => unknown.push(row),
        }
    }
    let (bucket, cross_vendor, base_note) = if !different.is_empty() {
        (different, true, None)
    } else if !same.is_empty() {
        (same, false, Some(SAME_VENDOR_NOTE))
    } else if !unsure.is_empty() {
        (unsure, false, Some(UNKNOWN_WORKER_MAKER_NOTE))
    } else if !unknown.is_empty() {
        let note = if worker_vendor.is_unknown() {
            UNKNOWN_BOTH_MAKERS_NOTE
        } else {
            UNKNOWN_REVIEWER_MAKER_NOTE
        };
        (unknown, false, Some(note))
    } else {
        return ReviewerChoice {
            outcome: reviewer_for(tier, w_rt, w_model, &[], false, StoredAnswer::Yes),
            note: None,
        };
    };
    let outcome = reviewer_for(
        tier,
        w_rt,
        w_model,
        &bucket,
        cross_vendor,
        StoredAnswer::Yes,
    );
    let note = match &outcome {
        RouteOutcome::Routed(_) => base_note.map(|text| match soon_better_at_ms(&worker_vendor) {
            Some(ms) => format!(
                "{text}; better reviewer free at {}",
                seat_start::format_utc_hhmm_ms(ms)
            ),
            None => text.to_owned(),
        }),
        _ => None,
    };
    ReviewerChoice { outcome, note }
}

fn collect_proposed_seat_names(
    project_store: &dyn wefton_state_ports::store::StorePort,
    current_task_id: &str,
    used: &mut BTreeSet<String>,
) {
    let Ok(tasks) = project_store.list("tasks", &|row| {
        row.id != current_task_id && row.fields.contains_key("seatsNeededProposals")
    }) else {
        return;
    };
    for task in tasks {
        if let Some(JsonValue::Array(items)) = task.fields.get("seatsNeededProposals") {
            for item in items {
                if let Some(name) = str_field(item, "name") {
                    used.insert(name.to_ascii_lowercase());
                }
            }
        }
    }
}

fn router_tier(tier: &str) -> Tier {
    match tier {
        "T0" | "T1" => Tier::T1,
        "T2" => Tier::T2,
        "T3" => Tier::T3,
        _ => Tier::T1,
    }
}

pub(super) fn assigned_worker(
    store: &dyn wefton_state_ports::store::StorePort,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store
        .get("tasks", task_id)?
        .and_then(|row| match row.fields.get("assignee") {
            Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
            _ => None,
        }))
}

pub(super) fn plan(
    coordinator: &SessionCoordinator,
    project_id: &str,
    task_id: &str,
    spawn_actor: &str,
    seats: &[(String, u32)],
    tier: &str,
) -> Result<Option<SeatsNeededPlan>, WeftonError> {
    let rtier = router_tier(tier);
    let catalog_for = |role: &str| -> Result<Option<Vec<CatalogModel>>, WeftonError> {
        if let Some(planner) = coordinator._retained_planner.as_ref()
            && let Some(cat) =
                planner.live_routing_catalog(&coordinator._services, project_id, role)?
        {
            return Ok(Some(cat));
        }
        fallback_catalog(coordinator, project_id)
    };

    let mut worker_catalog = match catalog_for("worker")? {
        Some(cat) => cat,
        None => return Ok(None),
    };
    let mut reviewer_catalog = catalog_for("reviewer")?.unwrap_or_else(|| worker_catalog.clone());

    let roster_rows = coordinator
        ._services
        .list_agent_rows(project_id, None, None, true)?;
    let mut used_names = BTreeSet::new();
    let mut existing_worker: Option<(String, String)> = None;
    let task_assignee = assigned_worker(coordinator._store.project_store(project_id)?, task_id)?;

    for row in &roster_rows {
        // A spawn refuses the name of a retired seat too, in any case.
        if let Some(name) = str_field(row, "name") {
            used_names.insert(name.to_ascii_lowercase());
        }
        if str_field(row, "status").is_some_and(|s| s.eq_ignore_ascii_case("retired")) {
            continue;
        }
        let role = str_field(row, "role").unwrap_or_default();
        if matches!(role, "worker" | "engineer")
            && let (Some(rt), Some(model)) = (
                str_field(row, "runtimePluginId"),
                str_field(row, "modelId").or_else(|| str_field(row, "model")),
            )
        {
            let is_task_worker = task_assignee.as_deref() == str_field(row, "id");
            if is_task_worker || existing_worker.is_none() {
                existing_worker = Some((rt.to_owned(), model.to_owned()));
            }
        }
    }
    // Proposals waiting for the leader to run spawn also reserve their name.
    if let Ok(project_store) = coordinator._store.project_store(project_id) {
        collect_proposed_seat_names(project_store, task_id, &mut used_names);
    }

    // Expand requested seats, keeping original order slots so we can route
    // workers/researchers before reviewers (reviewers need cross-vendor check).
    let mut slots: Vec<(String, String)> = Vec::new();
    for (role, count) in seats {
        for _ in 0..*count {
            let name = next_seat_name(role, task_id, &mut used_names);
            slots.push((role.clone(), name));
        }
    }

    let mut results: Vec<Option<SeatProposal>> = vec![None; slots.len()];
    let mut worker_pairs: Vec<(String, String)> = Vec::new();

    // Pass 1: non-reviewers.
    for (idx, (role, name)) in slots.iter().enumerate() {
        if role == "reviewer" {
            continue;
        }
        let outcome = match route(rtier, &worker_catalog) {
            RouteOutcome::Routed(r) => {
                bump_load(&mut worker_catalog, &r.runtime, &r.model);
                bump_load(&mut reviewer_catalog, &r.runtime, &r.model);
                if matches!(role.as_str(), "worker" | "engineer") {
                    worker_pairs.push((r.runtime.clone(), r.model.clone()));
                }
                let command = spawn_command(
                    project_id,
                    spawn_actor,
                    name,
                    role,
                    &r.runtime,
                    &r.model,
                    r.effort.as_deref(),
                );
                SeatProposalOutcome::Proposed {
                    runtime: r.runtime,
                    model: r.model,
                    effort: r.effort,
                    reason: short_reason(&r.reason),
                    command,
                    same_vendor_note: None,
                }
            }
            RouteOutcome::Hold { reason } => hold_outcome(
                coordinator,
                project_id,
                &worker_catalog,
                rtier,
                &reason,
                false,
            ),
            // The worker route never waits on the vendor question; a
            // held review leg reads as a hold with its own reason.
            RouteOutcome::ReviewHeld {
                reason_en,
                reason_zh,
                ..
            } => hold_outcome(
                coordinator,
                project_id,
                &worker_catalog,
                rtier,
                &format!("{reason_en} / {reason_zh}"),
                false,
            ),
        };
        results[idx] = Some(SeatProposal {
            role: role.clone(),
            name: name.clone(),
            outcome,
        });
    }

    // Pass 2: reviewers (cross-vendor relative to proposed worker, else existing worker).
    let reference_worker = worker_pairs.first().cloned().or(existing_worker);
    for (idx, (role, name)) in slots.iter().enumerate() {
        if role != "reviewer" {
            continue;
        }
        let ref_pair = reference_worker
            .as_ref()
            .map(|(rt, model)| (rt.as_str(), model.as_str()));
        let choice = plan_reviewer(rtier, ref_pair, &reviewer_catalog, |worker_vendor| {
            let snapshot = load_hold_snapshot(coordinator, project_id, &reviewer_catalog);
            soon_better_reviewer_ms(&snapshot, worker_vendor, &reviewer_catalog, rtier)
        });
        let outcome = match choice.outcome {
            RouteOutcome::Routed(r) => {
                bump_load(&mut reviewer_catalog, &r.runtime, &r.model);
                let reviewer_vendor = vendor_of_runtime_model(&r.runtime, &r.model);
                let also_shared = worker_pairs.iter().skip(1).any(|(runtime, model)| {
                    maker_relation(&reviewer_vendor, &vendor_of_runtime_model(runtime, model))
                        == MakerRelation::Same
                });
                let note = if also_shared {
                    let overlap = "The proposed reviewer shares a vendor with another proposed worker. / 建議的審查員與另一位建議的工作者使用同一家供應商。";
                    Some(match choice.note {
                        Some(note) => format!("{note}. {overlap}"),
                        None => overlap.to_owned(),
                    })
                } else {
                    choice.note
                };
                let command = spawn_command(
                    project_id,
                    spawn_actor,
                    name,
                    role,
                    &r.runtime,
                    &r.model,
                    r.effort.as_deref(),
                );
                SeatProposalOutcome::Proposed {
                    runtime: r.runtime,
                    model: r.model,
                    effort: r.effort,
                    reason: short_reason(&r.reason),
                    command,
                    same_vendor_note: note,
                }
            }
            RouteOutcome::Hold { reason } => hold_outcome(
                coordinator,
                project_id,
                &reviewer_catalog,
                rtier,
                &reason,
                true,
            ),
            // Proposals pass an answered vendor question, so the
            // review leg never waits here; a held leg reads as a
            // hold with its own reason.
            RouteOutcome::ReviewHeld {
                reason_en,
                reason_zh,
                ..
            } => hold_outcome(
                coordinator,
                project_id,
                &reviewer_catalog,
                rtier,
                &format!("{reason_en} / {reason_zh}"),
                true,
            ),
        };
        results[idx] = Some(SeatProposal {
            role: role.clone(),
            name: name.clone(),
            outcome,
        });
    }

    let proposals = results.into_iter().flatten().collect();
    Ok(Some(SeatsNeededPlan {
        tier: tier.to_owned(),
        proposals,
    }))
}

#[cfg(test)]
#[path = "seats_plan_tests.rs"]
mod r3_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_command_quotes_spaced_model_names() {
        let cmd = spawn_command(
            "proj_1",
            "agent:lead_1",
            "worker-1",
            "engineer",
            "google.agy",
            "gemini neon",
            Some("high"),
        );
        assert_eq!(
            cmd,
            "wefton agent spawn --seat --project proj_1 --actor agent:lead_1 --name worker-1 --role worker --runtime google.agy --model 'gemini neon' --effort high"
        );
    }

    #[test]
    fn next_seat_name_uses_task_tag_and_avoids_case_collisions() {
        let mut used = BTreeSet::new();
        used.insert("worker-ab12cd-1".to_owned());
        assert_eq!(
            next_seat_name("engineer", "task_AB12CD", &mut used),
            "worker-ab12cd-2"
        );
        assert_eq!(
            next_seat_name("worker", "task_99zzyy", &mut used),
            "worker-99zzyy-1"
        );
        assert_eq!(next_seat_name("worker", "任務-αβ", &mut used), "worker-x-1");
    }
}

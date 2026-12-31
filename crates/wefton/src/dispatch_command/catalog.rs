use super::*;
use wefton_contracts::model_ids::SeatPool;
use wefton_contracts::usage_records::QuotaGroup;
use wefton_dispatcher_rules::route::CatalogHold;
use wefton_usage::quota_summary::RoutingWindow;
use wefton_usage::report_service::{ROUTING_REFRESH_STALE_SECS, RoutingRefresh};
use wefton_usage::runtime_holds::{HoldKind, RuntimeHold};
use wefton_usage_rules::default_pools::{HoldReason, WindowHold};

/// Canonical runtime id for a catalog CLI name, resolved at this CLI
/// boundary: an admitted ready runtime of the same last segment first
/// (a person's admitted runtime always wins), then the contracts alias
/// table. Rules only ever see canonical ids.
pub(super) fn canon_runtime(cli: &str, ready: &[String]) -> String {
    // An admitted ready runtime of the same last segment always wins
    // over an alias (so a community runtime a person admitted keeps
    // its name); otherwise the contracts alias table decides.
    if !cli.contains('.')
        && let Some(id) = ready.iter().find(|id| id.rsplit('.').next() == Some(cli))
    {
        return id.clone();
    }
    wefton_contracts::runtime_list::aliases::canonical_runtime_id(cli)
}

#[cfg(test)]
pub(super) fn hold_blocks(hold_pool: &str, group: &str, seat: &SeatPool) -> bool {
    seat.covers_hold(&[], hold_pool, group)
}

fn hold_end(hold: &RuntimeHold) -> Option<std::time::SystemTime> {
    let end = match hold.kind {
        HoldKind::Quota { reset_at } => reset_at,
        HoldKind::Rate {
            next_eligible,
            retry_after,
            ..
        } => Some(next_eligible.max(retry_after.unwrap_or(0))),
    }?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(end))
}

fn blocked<'a>(
    holds: &'a [RuntimeHold],
    accounts: &[String],
    seat: &SeatPool,
    catalog: &[wefton_contracts::launch_answer::CatalogRow],
) -> Option<&'a RuntimeHold> {
    let find_hold = |pool: &SeatPool| {
        holds
            .iter()
            .filter(|hold| pool.covers_hold(catalog, hold.pool(), hold.quota_group()))
            .max_by_key(|hold| {
                let until = hold_end(hold);
                (until.is_none(), until)
            })
    };
    // Admission supports both escaped and pre-escape pool names. When
    // every account is held, name the first one that can become usable.
    find_hold(seat).or_else(|| {
        let per_account: Option<Vec<_>> = accounts
            .iter()
            .map(|account| find_hold(&seat.on_account(account)))
            .collect();
        per_account?.into_iter().min_by_key(|hold| {
            let until = hold_end(hold);
            (until.is_none(), until)
        })
    })
}

fn catalog_lookup_keys<'a>(display: &'a str, cli_id: &'a Option<String>) -> Vec<&'a str> {
    match cli_id {
        Some(id) if id != display => vec![display, id.as_str()],
        _ => vec![display],
    }
}

/// Every project id, so pool load can be counted across the whole
/// shared runtime pool instead of only the selected project.
fn all_project_ids(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    fallback: &str,
) -> Result<Vec<String>, WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    let projects = match bound_service(handles, ServiceSlot::Projects)? {
        BoundService::Projects(projects) => projects,
        _ => return Err(slot_failure("projects")),
    };
    let mut ids: Vec<String> = projects
        .projects()?
        .into_iter()
        .map(|project| project.id)
        .collect();
    if !ids.iter().any(|id| id == fallback) {
        ids.push(fallback.to_string());
    }
    Ok(ids)
}

/// Live catalog for routing: ready (admitted) runtimes only, load from
/// LIVE roster turns, quota from saved usage readings, holds read
/// fail-closed. A plan offers only what can start: each row is proved
/// by the one start function for this leg's role, and efforts narrow
/// to what the launch takes. Shared by `plan` and `launch` so a
/// launched route is checked against exactly the same live state a
/// plan is made from.
pub(super) fn live_catalog(
    set: &wefton_cli::compose::ServiceSet,
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    project_id: &str,
    role: &str,
) -> Result<Vec<CatalogModel>, WeftonError> {
    let (state, execution) = inputs_of(set)?;
    let sign_in = (role == "reviewer")
        .then(|| crate::app_entry::n01_login::SignInState::of(state, execution));
    // One source: readings older than 30 minutes are re-read now, when
    // the vendor can be read without a model turn, so the choice below
    // decides from what `usage` shows. Never fails the plan; what did
    // not land is named on the rows it left unknown.
    let refresh = refresh_stale_readings(state, execution, handles, project_id);
    live_catalog_for_state(
        &state.state,
        handles,
        project_id,
        role,
        std::time::SystemTime::now(),
        &|runtime| {
            #[cfg(test)]
            if super::tests::FIXTURE_CATALOG.get() {
                return None;
            }
            sign_in.as_ref().and_then(|check| check.signed_in(runtime))
        },
        &refresh,
    )
}

/// Re-read stale vendor usage before a dispatch choice. Empty when the
/// usage service cannot be built here: the choice then falls back to
/// the saved readings with their age named.
fn refresh_stale_readings(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    project_id: &str,
) -> std::collections::BTreeMap<String, wefton_usage::report_service::RoutingRefresh> {
    #[cfg(test)]
    if super::tests::FIXTURE_CATALOG.get() {
        return std::collections::BTreeMap::new();
    }
    let service = crate::app_entry::n01_compose::usage_authorization(state, execution)
        .ok()
        .and_then(|authorize| {
            wefton_usage::report_service::command_owner::report_receiver(
                state,
                execution,
                handles,
                Some(authorize),
            )
            .ok()
        });
    service.map_or_else(std::collections::BTreeMap::new, |service| {
        wefton_usage::report_service::refresh_stale_for_routing(
            &service,
            project_id,
            std::time::SystemTime::now(),
        )
    })
}

/// A reading age in words, English and Traditional Chinese.
fn reading_age(age_secs: u64) -> (String, String) {
    if age_secs < 3_600 {
        (
            format!("{}m", age_secs / 60),
            format!("{}分鐘", age_secs / 60),
        )
    } else if age_secs < 86_400 {
        (
            format!("{}h", age_secs / 3_600),
            format!("{}小時", age_secs / 3_600),
        )
    } else {
        (
            format!("{}d", age_secs / 86_400),
            format!("{}天", age_secs / 86_400),
        )
    }
}

/// Why a pool has no pace window, English and Traditional Chinese, from
/// the same saved windows `usage` shows: no reading, a reading too old
/// to trust (with what the dispatch-time re-read did), or a fresh
/// reading that names no reset, no remaining quota, or a passed reset.
/// Pure: unit-tested below.
fn pace_unknown_why(
    runtime: &str,
    windows: &[&RoutingWindow],
    refresh: Option<&RoutingRefresh>,
    now: std::time::SystemTime,
) -> (String, String) {
    use wefton_contracts::usage_records::ReadingValidity;
    if windows.is_empty() {
        return (
            "no usage reading saved".to_string(),
            "沒有已儲存的用量讀數".to_string(),
        );
    }
    let newest = windows
        .iter()
        .map(|window| window.reading.observed_at_utc)
        .max()
        .unwrap_or(now);
    let age_secs = now
        .duration_since(newest)
        .map(|age| age.as_secs())
        .unwrap_or(0);
    let refreshed = refresh.is_some_and(|outcome| outcome.refreshed);
    if age_secs > ROUTING_REFRESH_STALE_SECS && !refreshed {
        let (age_en, age_zh) = reading_age(age_secs);
        let (mut en, mut zh) = (
            format!("latest reading {age_en} old"),
            format!("最新讀數已是{age_zh}前"),
        );
        match refresh.and_then(|outcome| outcome.note.as_deref()) {
            Some(cause) => {
                en.push_str(&format!("; re-read before dispatch failed ({cause})"));
                zh.push_str(&format!("；派單前重讀失敗（{cause}）"));
            }
            None if wefton_usage_rules::read_parse::probe_beside_turns(runtime).0 => {
                en.push_str("; not re-read before dispatch");
                zh.push_str("；派單前未重讀");
            }
            None => {
                en.push_str("; the vendor cannot be re-read without a model turn");
                zh.push_str("；此廠商無法在不耗用模型回合下重讀");
            }
        }
        return (en, zh);
    }
    if age_secs > ROUTING_REFRESH_STALE_SECS {
        // A re-read landed but stored no new reading: the saved state
        // still cannot rank this pool.
        return (
            "re-read before dispatch stored no new reading".to_string(),
            "派單前重讀未存下新讀數".to_string(),
        );
    }
    // Windows the pace loop itself skips never explain the pool.
    let paceable: Vec<&&RoutingWindow> = windows
        .iter()
        .filter(|window| {
            !wefton_usage_rules::default_pools::unknown_codex_window(
                &window.reading.quota.runtime_or_route_id,
                &window.reading.quota.window,
            )
        })
        .collect();
    let future: Vec<&&RoutingWindow> = paceable
        .iter()
        .filter(|window| window.reading.reset_at_utc.is_some_and(|reset| reset > now))
        .copied()
        .collect();
    if !future.is_empty() {
        if future.iter().all(|window| {
            !window
                .reading
                .remaining_percent
                .is_some_and(|value| value.is_finite())
        }) {
            return (
                "latest reading names no remaining quota".to_string(),
                "最新讀數沒有剩餘配額".to_string(),
            );
        }
        // A future reset is known but no window ranked: the readings are
        // not usable (stale by the freshness bound, unmeasured, failed).
        let validity = future
            .iter()
            .max_by_key(|window| window.reading.observed_at_utc)
            .map(|window| window.reading.validity.clone())
            .unwrap_or(ReadingValidity::Unknown);
        return match validity {
            ReadingValidity::Stale => (
                "latest reading is stale".to_string(),
                "最新讀數已過期".to_string(),
            ),
            ReadingValidity::Invalid => (
                "latest reading failed".to_string(),
                "最新讀數讀取失敗".to_string(),
            ),
            _ => (
                "latest reading is not measured".to_string(),
                "最新讀數不是實測值".to_string(),
            ),
        };
    }
    if paceable
        .iter()
        .any(|window| window.reading.reset_at_utc.is_some())
    {
        return (
            "latest reset already passed".to_string(),
            "最新重設時間已過".to_string(),
        );
    }
    (
        "latest reading names no reset".to_string(),
        "最新讀數沒有重設時間".to_string(),
    )
}

pub(crate) fn live_catalog_for_state(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project_id: &str,
    role: &str,
    now_system: std::time::SystemTime,
    login_check: &dyn Fn(&str) -> Option<bool>,
    refresh: &std::collections::BTreeMap<String, wefton_usage::report_service::RoutingRefresh>,
) -> Result<Vec<CatalogModel>, WeftonError> {
    let policy = models_of(handles)?.spawn_model_policy()?;
    let now_epoch_ms = u64::try_from(
        now_system
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
    )
    .unwrap_or(u64::MAX);
    // Fail closed: an unreadable hold store must never read as "no hold".
    let holds = wefton_usage::runtime_holds::peek_all(state.store(), now_epoch_ms).map_err(
        |error| {
            failure(
                ErrorCode::IntegrityFailure,
                &format!(
                    "could not read live runtime holds ({}); refusing to plan or launch without hold state — check the data directory and retry / 無法讀取即時執行環境暫停狀態（{}）；在缺少暫停狀態時拒絕計畫或啟動 — 請檢查資料目錄後重試",
                    error.message, error.message
                ),
                "hold_read_failed",
            )
        },
    )?;
    let mut ready = crate::app_entry::dispatch_choice::ready_runtimes(state.filesystem())?;
    let consent = state
        .filesystem()
        .bound_data_root()
        .ok()
        .and_then(|root| crate::app_entry::paid_models::stored_consent(&root));
    crate::app_entry::paid_models::filter(
        consent,
        &mut ready,
        state.filesystem(),
        Some(project_id),
    );
    let agents = agents_of(handles)?;
    let bindings = agents.bindings(project_id).map_err(|error| {
        failure(
            ErrorCode::IntegrityFailure,
            &error.message,
            "bindings_failed",
        )
    })?;
    // Reserve per runtime for the pace line and the safe floor. Read
    // fail-closed like holds: unreadable limits or an unparseable usage
    // section must refuse loudly, never silently route with a zero
    // reserve. A missing section (no configuration) still means the
    // defaults, which carry no reserve.
    let (limits, usage_settings) = {
        use wefton_feature_ports::projects::ProjectService;
        let limits = handles
            .effective_project_limits(project_id)
            .map_err(|error| {
                failure(
                    ErrorCode::IntegrityFailure,
                    &format!(
                        "could not read project usage limits ({}); refusing to plan or launch without the reserve floor — check the data directory and retry / 無法讀取專案用量上限（{}）；在缺少保留下限時拒絕計畫或啟動 — 請檢查資料目錄後重試",
                        error.message, error.message
                    ),
                    "usage_limits_read_failed",
                )
            })?;
        let section = match &limits {
            JsonValue::Object(map) => map.get("usage"),
            _ => None,
        };
        let usage = wefton_usage_rules::pacing_settings::resolve_usage_settings(section).map_err(|error| {
            failure(
                ErrorCode::IntegrityFailure,
                &format!(
                    "project usage settings are invalid ({}); refusing to plan or launch without the reserve floor — fix the limits and retry / 專案用量設定無效（{}）；在缺少保留下限時拒絕計畫或啟動 — 請修正上限後重試",
                    error.message, error.message
                ),
                "usage_settings_invalid",
            )
        })?;
        (limits, usage)
    };
    let readings = wefton_usage::quota_summary::routing_windows(
        state.clone(),
        &bindings,
        &usage_settings,
        now_system,
    )?;
    #[derive(Debug, Clone)]
    struct PaceBest {
        allowance: f64,
        hours_left: Option<f64>,
        remaining: f64,
        window: String,
    }
    let mut quota_by_runtime = std::collections::BTreeMap::<(String, Option<String>), u32>::new();
    let mut pace_by_runtime =
        std::collections::BTreeMap::<(String, Option<String>), PaceBest>::new();
    let mut held_by_runtime =
        std::collections::BTreeMap::<String, Vec<(QuotaGroup, String, WindowHold)>>::new();
    for window in &readings {
        let row = window.reading.clone();
        let runtime = canon_runtime(&row.quota.runtime_or_route_id, &ready);
        if let Some(hold) = window.hold {
            held_by_runtime.entry(runtime.clone()).or_default().push((
                row.quota.group(),
                row.quota.window.clone(),
                hold,
            ));
        }
        use wefton_contracts::usage_records::{ReadingCompleteness, ReadingValidity};
        if row.validity != ReadingValidity::Valid
            || row.completeness == ReadingCompleteness::Unknown
            || row.quota.model_scope.as_deref() == Some("")
        {
            continue;
        }
        let key = (runtime.clone(), row.quota.model_scope.clone());
        if let Some(pct) = row
            .used_percent
            .filter(|value| value.is_finite() && *value >= 0.0)
        {
            // Display percentages are whole numbers. Truncation preserves
            // the exact exhaustion boundary (99.6% remains eligible).
            let slot = quota_by_runtime.entry(key.clone()).or_default();
            *slot = (*slot).max(pct.min(100.0) as u32);
        }
        // Same live reading and window the pace line uses. The
        // allowance comes from `window_line` (which calls the decided
        // `allowance_per_hour`); dispatch never recomputes the formula.
        if let Some(remaining) = row.remaining_percent.filter(|value| value.is_finite()) {
            let reserve = f64::from(wefton_usage_rules::pacing_settings::reserve_percent_for(
                &usage_settings.pacing,
                &runtime,
            ));
            if wefton_usage_rules::default_pools::unknown_codex_window(&runtime, &row.quota.window)
            {
                continue;
            }
            let pace_win = wefton_usage_rules::pace_line::PaceWindow {
                window: row.quota.window.clone(),
                remaining_percent: remaining,
                reserve_percent: reserve,
                reset_at: row.reset_at_utc,
            };
            let line = wefton_usage_rules::pace_line::window_line(&pace_win, &[], now_system);
            if let Some(allowance) = line.allowance_per_hour.filter(|v| v.is_finite()) {
                let candidate = PaceBest {
                    allowance,
                    hours_left: line.hours_left.filter(|v| v.is_finite() && *v > 0.0),
                    remaining,
                    window: row.quota.window.clone(),
                };
                match pace_by_runtime.get(&key) {
                    None => {
                        pace_by_runtime.insert(key, candidate);
                    }
                    Some(known) => {
                        // Tightest window wins, like the pool pace line:
                        // the pool is ranked by its lowest allowance.
                        let better = candidate.allowance.total_cmp(&known.allowance)
                            == std::cmp::Ordering::Less
                            || (candidate.allowance == known.allowance
                                && match (candidate.hours_left, known.hours_left) {
                                    (Some(a), Some(b)) => a < b,
                                    (Some(_), None) => true,
                                    _ => false,
                                })
                            || (candidate.allowance == known.allowance
                                && candidate.hours_left == known.hours_left
                                && candidate.window < known.window);
                        if better {
                            pace_by_runtime.insert(key, candidate);
                        }
                    }
                }
            }
        }
    }
    // Why pools without a pace window cannot rank by reset: the same
    // saved readings `usage` shows, named per pool for the route
    // reason. A pool with no reading at all keeps the default below.
    let mut windows_by_runtime = std::collections::BTreeMap::<String, Vec<&RoutingWindow>>::new();
    for window in &readings {
        windows_by_runtime
            .entry(canon_runtime(
                &window.reading.quota.runtime_or_route_id,
                &ready,
            ))
            .or_default()
            .push(window);
    }
    let mut why_by_runtime = std::collections::BTreeMap::<String, (String, String)>::new();
    for (runtime, windows) in &windows_by_runtime {
        if pace_by_runtime.keys().any(|(paced, _)| paced == runtime) {
            continue;
        }
        why_by_runtime.insert(
            runtime.clone(),
            pace_unknown_why(runtime, windows, refresh.get(runtime), now_system),
        );
    }
    // LIVE pool usage: turns running right now, counted across every
    // project because runtime pools are shared between projects. A
    // failed roster read fails closed, never reads as an idle pool.
    // Historical manual telemetry never counts.
    let mut live_unscoped: std::collections::BTreeMap<String, u64> =
        std::collections::BTreeMap::new();
    let mut live_model: std::collections::BTreeMap<(String, String), u64> =
        std::collections::BTreeMap::new();
    for other_project in all_project_ids(handles, project_id)? {
        let roster = agents.roster(&other_project).map_err(|error| {
            failure(
                ErrorCode::IntegrityFailure,
                &format!(
                    "could not read the live agent roster ({}); refusing to plan or launch without load state — check the data directory and retry / 無法讀取即時代理名冊（{}）；在缺少負載狀態時拒絕計畫或啟動 — 請檢查資料目錄後重試",
                    error.message, error.message
                ),
                "roster_read_failed",
            )
        })?;
        for binding in &roster {
            if binding.current_turn.is_none() {
                continue;
            }
            let runtime = canon_runtime(&binding.runtime_or_route_id, &ready);
            // A binding with a model scope counts against that model
            // only; a binding without one counts against every model
            // on the pool. The two never double-count one turn.
            let mut scoped = false;
            for assoc in &binding.pool_model_associations {
                if let Some(model) = &assoc.model_scope {
                    scoped = true;
                    *live_model
                        .entry((runtime.clone(), model.clone()))
                        .or_default() += 1;
                }
            }
            if !scoped {
                *live_unscoped.entry(runtime).or_default() += 1;
            }
        }
    }
    let mut cost_by_model: std::collections::BTreeMap<(String, String), u32> =
        std::collections::BTreeMap::new();
    if let Ok(entries) = models_of(handles)?.catalog() {
        for entry in entries {
            let rank = match entry.cost_tier {
                wefton_feature_ports::models::CostTier::Free => 0,
                wefton_feature_ports::models::CostTier::Low => 1,
                wefton_feature_ports::models::CostTier::Mid => 2,
                wefton_feature_ports::models::CostTier::High => 3,
                wefton_feature_ports::models::CostTier::Unknown => 2,
            };
            cost_by_model.insert((canon_runtime(&entry.runtime, &ready), entry.id), rank);
        }
    }
    let mut accounts = std::collections::BTreeMap::new();
    if !holds.is_empty() {
        use wefton_usage::vendor_accounts::ordered;
        for entry in &policy.catalog {
            let runtime = canon_runtime(&entry.runtime, &ready);
            if accounts.contains_key(&runtime) {
                continue;
            }
            let mut pools = Vec::new();
            for account in ordered(state.store(), &runtime)? {
                pools.push(account.label);
            }
            accounts.insert(runtime, pools);
        }
    }
    let root = state.filesystem().bound_data_root()?;
    let mut reserved = Vec::new();
    for spec in [false, true] {
        if let Some(p) = crate::optimizer::ledger::reviewers(&root, project_id, spec)?
            && let Some(a) = p.audit
        {
            reserved.push(a);
        }
    }
    let os = std::env::consts::OS;
    let project_row = state.store().get("projects", project_id).ok().flatten();
    let network = project_row
        .as_ref()
        .and_then(|row| wefton_contracts::launch_answer::project_network(&row.fields));
    let answer_rows: Vec<wefton_contracts::launch_answer::CatalogRow> = policy
        .catalog
        .iter()
        .map(|entry| wefton_contracts::launch_answer::CatalogRow {
            model: entry.model.clone(),
            cli_id: entry.cli_id.clone(),
            efforts: entry.efforts.clone(),
            namespace: entry.runtime.clone(),
        })
        .collect();
    // Manifest facts per runtime and model, read once: the stored
    // levels the last probe stored for the row's model are what the
    // core judges and what the row offers. An unreadable plan leaves
    // the row's efforts unfiltered; the launch judges it.
    let mut acp_by_runtime: std::collections::BTreeMap<
        (String, String),
        wefton_contracts::launch_answer::AcpInput,
    > = std::collections::BTreeMap::new();
    let mut login_cache = std::collections::BTreeMap::new();
    Ok(policy
        .catalog
        .iter()
        .filter(|entry| {
            // One key: a reserved pin names the row by label or id.
            let runtime = canon_runtime(&entry.runtime, &ready);
            !reserved.iter().any(|pin| {
                wefton_contracts::model_ids::same_model(&runtime, &answer_rows, pin, &entry.model)
            })
        })
        .map(|entry| {
            let runtime = canon_runtime(&entry.runtime, &ready);
            let acp = acp_by_runtime
                .entry((runtime.clone(), entry.model.clone()))
                .or_insert_with(|| {
                    crate::app_entry::dispatch_choice::acp_facts_for_state(
                        state.as_ref(),
                        &runtime,
                        Some(entry.model.as_str()),
                    )
                    .unwrap_or(wefton_contracts::launch_answer::AcpInput::UnknownManifest)
                })
                .clone();
            // Whatever the plan offers can start: the one function
            // proves the row for this leg's role, with no model or
            // effort the launch would refuse.
            let admitted = ready.contains(&runtime);
            let signed_in = if admitted {
                *login_cache
                    .entry(runtime.clone())
                    .or_insert_with(|| login_check(&runtime))
            } else {
                None
            };
            let startable = matches!(
                wefton_contracts::launch_answer::answer(
                    &wefton_contracts::launch_answer::StartQuery {
                        runtime: &runtime,
                        role,
                        os,
                        model: Some(entry.model.as_str()),
                        effort: None,
                        network,
                        machine: wefton_contracts::launch_answer::MachineFacts {
                            program_admitted: Some(admitted),
                            signed_in,
                            full_network_verified: None,
                            admitted_identity: None,
                        },
                        catalog: &answer_rows,
                        acp: acp.clone(),
                        agent: None,
                    }
                ),
                wefton_contracts::launch_answer::StartAnswer::Launch(_)
            );
            let efforts = wefton_contracts::launch_answer::launchable_efforts(
                &runtime,
                os,
                &entry.efforts,
                &acp,
            );
            let pools = accounts.get(&runtime).map_or(&[][..], Vec::as_slice);
            let model_keys = catalog_lookup_keys(&entry.model, &entry.cli_id);
            let seat = SeatPool::new(&runtime, None, Some(&entry.model), None);
            // One key: a reading scoped by label meets the row's id
            // (and the reverse), and a `a|b` scope meets each name.
            let names_row = |key: &(String, Option<String>)| {
                let (key_runtime, scope) = key;
                key_runtime == &runtime && seat.matches_quota_scope(&answer_rows, scope.as_deref())
            };
            let quota_pct = quota_by_runtime
                .iter()
                .filter(|(key, _)| names_row(key))
                .map(|(_, pct)| *pct)
                .max();
            let saved_holds: Vec<_> = held_by_runtime
                .get(&runtime)
                .into_iter()
                .flatten()
                .filter(|(group, _, _)| {
                    seat.matches_quota_scope(&answer_rows, group.model_scope.as_deref())
                })
                .cloned()
                .collect();
            // The launch refusal code distinguishes an exhausted reading
            // from a durable hold on the seat.
            let blocking_hold = blocked(&holds, pools, &seat, &answer_rows);
            let exhausted = blocking_hold.is_some_and(|hold| {
                matches!(hold.kind, HoldKind::Quota { .. })
                    && matches!(
                        hold.reason.as_str(),
                        "quota"
                            | "quota_provisional"
                            | wefton_usage::runtime_holds::MEASURED_PLAN_LIMIT
                    )
            }) || saved_holds
                .iter()
                .any(|(_, _, hold)| hold.reason == HoldReason::Exhausted);
            let blocked_hours_left = blocking_hold
                .and_then(hold_end)
                .or_else(|| {
                    saved_holds
                        .iter()
                        .filter_map(|(_, _, hold)| hold.until)
                        .max()
                })
                .map(|until| {
                    until
                        .duration_since(now_system)
                        .unwrap_or_default()
                        .as_secs_f64()
                        / 3_600.0
                });
            let reason = blocking_hold
                .map(|hold| {
                    let until = hold_end(hold);
                    if matches!(hold.kind, HoldKind::Quota { .. }) {
                        let observed_reset = hold.reason != "quota_provisional";
                        let mut text = WindowHold {
                            reason: HoldReason::Exhausted,
                            until: until.filter(|_| observed_reset),
                        }
                        .description(&format!(
                            "{} ({})",
                            hold.pool(),
                            hold.quota_group()
                        ));
                        if !observed_reset && let Some(at) = until {
                            let at = wefton_usage_rules::present::quota_utc_timestamp(at);
                            text.push_str(&format!(" Next check at {at}. / 下次查詢於 {at}。"));
                        }
                        text
                    } else {
                        let until = until.map_or_else(
                            || "unknown / 未知".into(),
                            wefton_usage_rules::present::quota_utc_timestamp,
                        );
                        format!(
                            "{} ({}) retry after {until} / {}（{}）{until} 後重試",
                            hold.pool(),
                            hold.quota_group(),
                            hold.pool(),
                            hold.quota_group()
                        )
                    }
                })
                .or_else(|| {
                    let (group, window, hold) = saved_holds
                        .iter()
                        .max_by_key(|(_, _, hold)| (hold.until.is_none(), hold.until))?;
                    Some(format!("{} {}", group.label(), hold.description(window)))
                });
            let hold = reason.map(|reason| CatalogHold { exhausted, reason });
            let pace = pace_by_runtime
                .iter()
                .filter(|(key, _)| names_row(key))
                .map(|(_, best)| best)
                .min_by(|a, b| {
                    a.allowance
                        .total_cmp(&b.allowance)
                        .then_with(|| match (a.hours_left, b.hours_left) {
                            (Some(x), Some(y)) => x.total_cmp(&y),
                            (Some(_), None) => std::cmp::Ordering::Less,
                            (None, Some(_)) => std::cmp::Ordering::Greater,
                            (None, None) => std::cmp::Ordering::Equal,
                        })
                        .then_with(|| a.window.cmp(&b.window))
                });
            // Load for one model row: turns scoped to this model plus
            // turns on the pool with no model scope (they occupy the
            // pool whatever model they run).
            let load_count = live_model
                .iter()
                .filter(|((key_runtime, scope), _)| {
                    key_runtime == &runtime && seat.matches_quota_scope(&answer_rows, Some(scope))
                })
                .map(|(_, count)| *count)
                .sum::<u64>()
                + live_unscoped.get(&runtime).copied().unwrap_or(0);
            let cost_rank = model_keys
                .iter()
                .filter_map(|model| {
                    cost_by_model
                        .get(&(runtime.clone(), (*model).to_owned()))
                        .copied()
                })
                .max()
                .unwrap_or(2);
            CatalogModel {
                available: !is_placeholder(&entry.model)
                    && admitted
                    && startable
                    && signed_in != Some(false),
                is_main_model: wefton_contracts::runtime_list::aliases::launch_default_model(
                    &runtime,
                ) == Some(entry.model.as_str()),
                class: entry.tier.clone(),
                load_count,
                quota_pct,
                blocked_hours_left,
                effort_required: wefton_contracts::runtime_list::aliases::launch_requires_effort(
                    &runtime,
                ),
                hold,
                cost_rank: wefton_policy_rules::policy_limits::dispatch_cost_rank(
                    &limits, cost_rank,
                ),
                pace_allowance: pace.map(|p| p.allowance),
                pace_hours_left: pace.and_then(|p| p.hours_left),
                pace_remaining: pace.map(|p| p.remaining),
                pace_window: pace.map(|p| p.window.clone()),
                pace_unknown_why: if pace.is_some() {
                    None
                } else {
                    Some(why_by_runtime.get(&runtime).cloned().unwrap_or((
                        "no usage reading saved".to_string(),
                        "沒有已儲存的用量讀數".to_string(),
                    )))
                },
                runtime,
                model: entry.model.clone(),
                efforts,
            }
        })
        .collect())
}

/// Re-validate a planned route at launch with exactly the planning
/// rules: the shared `usable` predicate (admitted, ready, no hold,
/// below the quota limit, above the reserve floor), the planned effort
/// still offered, and — for workers — the rule that Claude models
/// inside the agy account are reviewers only. Refusals name the live reading.
pub(super) fn revalidate_route(
    catalog: &[CatalogModel],
    role: &str,
    runtime: &str,
    model: &str,
    effort: &Option<String>,
) -> Result<(), WeftonError> {
    let effort_text = effort.as_deref().unwrap_or("unset");
    let refuse = |cause: &str, detail: String| {
        let mut error = failure(
            ErrorCode::InvalidInput,
            &format!(
                "planned {role} route {runtime} {model} effort={effort_text} is no longer usable in the live catalog ({detail}); refusing to substitute silently — make a new plan / 已計畫的 {role} 路由 {runtime} {model} effort={effort_text} 在即時目錄中已不可用（{detail}）；拒絕悄悄替換 — 請建立新計畫"
            ),
            "dispatch_route_unavailable",
        );
        error
            .details
            .insert("cause".into(), JsonValue::String(cause.into()));
        error
    };
    let Some(row) = catalog
        .iter()
        .find(|row| row.runtime == runtime && row.model == model)
    else {
        return Err(refuse(
            "runtime_unknown",
            "route absent from the live catalog / 路由已不在即時目錄中".into(),
        ));
    };
    if role == "worker" && is_agy_claude(row) {
        return Err(refuse("seat_blocked",
            "Claude models inside the agy account are reviewers only, never workers / agy 帳號內的 Claude 模型只能擔任審查員，不得擔任工人".into(),
        ));
    }
    if !usable(row) {
        let quota = row
            .quota_pct
            .map(|pct| format!("{pct}%"))
            .unwrap_or_else(|| "unknown".into());
        let cause = if !row.available {
            "runtime_unknown"
        } else if row.hold.as_ref().is_some_and(|hold| hold.exhausted) {
            "quota_exhausted"
        } else {
            "seat_blocked"
        };
        return Err(refuse(
            cause,
            format!(
                "available={}, quota={quota}{}",
                row.available,
                row.hold
                    .as_ref()
                    .map_or_else(String::new, |hold| format!(", {}", hold.reason))
            ),
        ));
    }
    if let Some(want) = effort
        && !row.efforts.iter().any(|e| e.eq_ignore_ascii_case(want))
    {
        return Err(refuse(
            "effort_gone",
            format!("planned effort {want} is not offered now / 已計畫的 effort {want} 目前未提供"),
        ));
    }
    if effort.is_none() && row.efforts.is_empty() && row.effort_required {
        return Err(refuse(
            "effort_gone",
            format!(
                "planned route has no effort but {runtime} needs a named one / 已計畫的路由沒有 effort，但 {runtime} 需要一個具名的"
            ),
        ));
    }
    Ok(())
}

/// Prove a launch choice with the one start function BEFORE `launching`
/// is stored, so a refused launch never strands a plan in a half
/// state. Shared by the worker seats and the reviewer leg.
pub(super) fn prove_launch_choice(
    set: &wefton_cli::compose::ServiceSet,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project_id: &str,
    role: &str,
    runtime: &str,
    model: &str,
    effort: Option<&str>,
) -> Result<(), WeftonError> {
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer_dated,
    };
    let policy = models_of(handles)?.spawn_model_policy()?;
    let (state, _execution) = inputs_of(set)?;
    let ready = choice_inputs_of(set, handles, Some(project_id))?.ready;
    let project_row = state
        .state
        .store()
        .get("projects", project_id)
        .ok()
        .flatten();
    let network = project_row
        .as_ref()
        .and_then(|row| wefton_contracts::launch_answer::project_network(&row.fields));
    let rows: Vec<CatalogRow> = policy
        .catalog
        .iter()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    // At launch the plan must exist: a community runtime without a
    // checked plan cannot start, so its error refuses. The stored
    // probe for this model rules, like the plan that chose it.
    let acp = crate::app_entry::dispatch_choice::acp_facts_for_state(
        state.state.as_ref(),
        runtime,
        Some(model),
    )?;
    let query = StartQuery {
        runtime,
        role,
        os: std::env::consts::OS,
        model: Some(model),
        effort,
        network,
        machine: MachineFacts {
            program_admitted: Some(ready.contains(&runtime.to_owned())),
            signed_in: None,
            full_network_verified: None,
            admitted_identity: None,
        },
        catalog: &rows,
        acp,
        agent: None,
    };
    let is_old = || wefton_models::models_catalog::list_is_old(state.state.as_ref());
    match answer_dated(&query, &is_old) {
        StartAnswer::Launch(_) => Ok(()),
        StartAnswer::Refused(refusal) => {
            let mut message = format!(
                "planned {role} launch {runtime} {model} cannot start: {} / 已計畫的 {role} 啟動 {runtime} {model} 無法啟動：{}",
                refusal.message, refusal.message
            );
            if let Some(repair) = refusal.repair {
                message.push_str(&format!(" Repair: {repair} / 修正：{repair}"));
            }
            Err(failure(ErrorCode::InvalidInput, &message, refusal.reason))
        }
    }
}

pub(super) fn check_reserve(
    catalog: &[CatalogModel],
    tier: &str,
    runtime: &str,
    model: &str,
) -> Result<(), WeftonError> {
    // A missing row is refused by revalidation, which runs first; the
    // reserve only judges a row the catalog still holds.
    let reserved = catalog
        .iter()
        .find(|row| row.runtime == runtime && row.model == model)
        .is_some_and(|row| {
            wefton_dispatcher_rules::route::top_reserved(
                Tier::parse(tier).unwrap_or(Tier::T2),
                catalog,
                row,
            )
        });
    if reserved {
        return Err(failure(
            ErrorCode::InvalidInput,
            wefton_dispatcher_rules::route::TOP_RESERVED,
            "top_seat_reserved",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod pace_why_tests {
    use super::*;
    use std::time::{Duration, SystemTime};
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, QuotaReading, ReadingCompleteness, ReadingValidity,
        ResetSemantics, UsageSourceEvidence,
    };

    fn reading(
        observed_ago_secs: u64,
        reset_in_secs: Option<i64>,
        remaining: Option<f64>,
        validity: ReadingValidity,
    ) -> RoutingWindow {
        let now = SystemTime::now();
        RoutingWindow {
            reading: QuotaReading {
                quota: QuotaIdentity {
                    project_id: "p".into(),
                    runtime_or_route_id: "meta.muse".into(),
                    opaque_source_id: "s".into(),
                    pool: "p".into(),
                    window: "weekly".into(),
                    model_scope: None,
                },
                record_id: "r".into(),
                sequence: 1,
                observed_at_utc: now - Duration::from_secs(observed_ago_secs),
                used_percent: Some(96.0),
                remaining_percent: remaining,
                reset_at_utc: reset_in_secs.map(|delta| {
                    if delta >= 0 {
                        now + Duration::from_secs(delta as u64)
                    } else {
                        now - Duration::from_secs((-delta) as u64)
                    }
                }),
                reset_semantics: ResetSemantics::Unknown,
                quota_episode_id: String::new(),
                source_evidence: UsageSourceEvidence {
                    source_id: "s".into(),
                    source_version: None,
                    runtime_version: None,
                    probed_at: None,
                    evidence_refs: Vec::new(),
                },
                basis: Some(MeasurementBasis::Measured),
                completeness: ReadingCompleteness::Complete,
                validity,
                reason: None,
                history_incomplete: false,
            },
            hold: None,
        }
    }

    fn why_of(windows: &[RoutingWindow], refresh: Option<&RoutingRefresh>) -> (String, String) {
        why_of_runtime("meta.muse", windows, refresh)
    }

    fn why_of_runtime(
        runtime: &str,
        windows: &[RoutingWindow],
        refresh: Option<&RoutingRefresh>,
    ) -> (String, String) {
        let refs: Vec<&RoutingWindow> = windows.iter().collect();
        pace_unknown_why(runtime, &refs, refresh, SystemTime::now())
    }

    #[test]
    fn no_reading_says_so() {
        let (en, zh) = why_of(&[], None);
        assert_eq!(en, "no usage reading saved");
        assert_eq!(zh, "沒有已儲存的用量讀數");
    }

    #[test]
    fn old_reading_names_age_and_failed_reread() {
        // Live 12-28: the week's reading was 15 hours old. The reason
        // names the age and what the dispatch-time re-read did.
        let windows = [reading(
            15 * 3600,
            Some(3 * 3600),
            Some(4.0),
            ReadingValidity::Stale,
        )];
        let failed = RoutingRefresh {
            refreshed: false,
            note: Some("usage_source_timed_out".into()),
        };
        let (en, zh) = why_of(&windows, Some(&failed));
        assert!(
            en.contains("latest reading 15h old")
                && en.contains("re-read before dispatch failed (usage_source_timed_out)"),
            "{en}"
        );
        assert!(
            zh.contains("15小時") && zh.contains("派單前重讀失敗"),
            "{zh}"
        );
    }

    #[test]
    fn old_reading_without_reread_says_so() {
        // meta.muse cannot be read beside its turns, so no re-read is
        // even tried: the reason says so. A vendor that can be read
        // (openai.codex) but was not re-read on this path says that.
        let windows = [reading(
            2 * 3600,
            Some(3600),
            Some(4.0),
            ReadingValidity::Stale,
        )];
        let (en, zh) = why_of(&windows, None);
        assert!(
            en.contains("latest reading 2h old")
                && en.contains("cannot be re-read without a model turn"),
            "{en}"
        );
        assert!(
            zh.contains("2小時") && zh.contains("不耗用模型回合"),
            "{zh}"
        );
        let (en, zh) = why_of_runtime("openai.codex", &windows, None);
        assert!(
            en.contains("latest reading 2h old") && en.contains("not re-read before dispatch"),
            "{en}"
        );
        assert!(zh.contains("2小時") && zh.contains("派單前未重讀"), "{zh}");
    }

    #[test]
    fn fresh_reading_without_reset_says_so() {
        let windows = [reading(60, None, Some(4.0), ReadingValidity::Valid)];
        let (en, zh) = why_of(&windows, None);
        assert_eq!(en, "latest reading names no reset");
        assert_eq!(zh, "最新讀數沒有重設時間");
    }

    #[test]
    fn passed_reset_says_so() {
        let windows = [reading(60, Some(-3600), Some(4.0), ReadingValidity::Stale)];
        let (en, zh) = why_of(&windows, None);
        assert_eq!(en, "latest reset already passed");
        assert_eq!(zh, "最新重設時間已過");
    }
}

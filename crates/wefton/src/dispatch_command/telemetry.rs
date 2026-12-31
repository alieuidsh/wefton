use super::*;
use std::collections::{BTreeMap, BTreeSet};
use wefton_dispatcher_rules::telemetry::{
    CapacityClocks, CapacitySignals, CapacityThresholds, capacity_signals,
};

fn decode(value: &serde_json::Value) -> AttemptRecord {
    AttemptRecord {
        goal_id: value["goal_id"].as_str().unwrap_or("").into(),
        task_id: value["task_id"].as_str().unwrap_or("").into(),
        attempt_id: value["attempt_id"].as_str().unwrap_or("").into(),
        // Rows written before kinds existed are worker rows: they
        // must never count as review verdicts.
        kind: value["kind"]
            .as_str()
            .and_then(AttemptKind::parse)
            .unwrap_or(AttemptKind::Worker),
        runtime: value["runtime"].as_str().unwrap_or("").into(),
        model: value["model"].as_str().unwrap_or("").into(),
        effort: value["effort"].as_str().map(str::to_owned),
        tier: value["tier"].as_str().unwrap_or("").into(),
        wall_seconds: value["wall_seconds"].as_u64().unwrap_or(0),
        verdict: value["verdict"].as_str().unwrap_or("INCONCLUSIVE").into(),
        quota_pct: value["quota_pct"].as_f64(),
        cost_usd: value["cost_usd"].as_f64(),
    }
}

fn encode(record: &AttemptRecord, project: Option<&str>, plan: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "project_id":project,"plan_id":plan,
        "goal_id":record.goal_id,"task_id":record.task_id,"attempt_id":record.attempt_id,
        "kind":record.kind.name(),"runtime":record.runtime,"model":record.model,"effort":record.effort,
        "tier":record.tier,"wall_seconds":record.wall_seconds,"verdict":record.verdict,
        "quota_pct":record.quota_pct,"cost_usd":record.cost_usd,
    })
}

pub(super) fn record(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse(
        argv.get(1..).unwrap_or_default(),
        &[
            "actor",
            "project",
            "goal-id",
            "task-id",
            "attempt-id",
            "kind",
            "plan-id",
            "runtime",
            "model",
            "effort",
            "tier",
            "wall-seconds",
            "verdict",
            "quota-pct",
            "cost-usd",
        ],
        &["json"],
    )?;
    let need = |name: &str| -> Result<String, WeftonError> {
        flags
            .value(name)
            .map(str::to_owned)
            .ok_or_else(|| usage("dispatch record needs --goal-id, --task-id, --attempt-id, --runtime, --model, --tier, --wall-seconds and --verdict / dispatch record 需要 --goal-id、--task-id、--attempt-id、--runtime、--model、--tier、--wall-seconds 與 --verdict"))
    };
    let kind = match flags.value("kind") {
        Some(text) => AttemptKind::parse(text).ok_or_else(|| {
            usage("dispatch record --kind must be worker or review / --kind 須為 worker 或 review")
        })?,
        None => AttemptKind::Worker,
    };
    let record = AttemptRecord {
        goal_id: need("goal-id")?,
        task_id: need("task-id")?,
        attempt_id: need("attempt-id")?,
        kind,
        runtime: need("runtime")?,
        model: need("model")?,
        effort: flags.value("effort").map(str::to_owned),
        tier: need("tier")?,
        wall_seconds: need("wall-seconds")?.parse().map_err(|_| {
            usage("dispatch record --wall-seconds must be a whole number / --wall-seconds 須為整數")
        })?,
        verdict: need("verdict")?,
        quota_pct: match flags.value("quota-pct") {
            Some(text) => {
                let value: f64 = text.parse().map_err(|_| {
                    usage("dispatch record --quota-pct must be a number / --quota-pct 須為數字")
                })?;
                if !value.is_finite() || !(0.0..=100.0).contains(&value) {
                    return Err(usage(
                        "dispatch record --quota-pct must be a finite number from 0 to 100 / --quota-pct 須為 0 到 100 的有限數字",
                    ));
                }
                Some(value)
            }
            None => None,
        },
        cost_usd: match flags.value("cost-usd") {
            Some(text) => {
                let value: f64 = text.parse().map_err(|_| {
                    usage("dispatch record --cost-usd must be a number / --cost-usd 須為數字")
                })?;
                if !value.is_finite() || value < 0.0 {
                    return Err(usage(
                        "dispatch record --cost-usd must be a finite number, 0 or more / --cost-usd 須為有限數字且不小於 0",
                    ));
                }
                Some(value)
            }
            None => None,
        },
    };
    if Tier::parse(&record.tier).is_none() {
        return Err(usage(
            "dispatch record --tier must be T1, T2 or T3 / --tier 須為 T1、T2 或 T3",
        ));
    }
    if !matches!(record.verdict.as_str(), "PASS" | "FAIL" | "INCONCLUSIVE") {
        return Err(usage(
            "dispatch record --verdict must be PASS, FAIL or INCONCLUSIVE / --verdict 須為 PASS、FAIL 或 INCONCLUSIVE",
        ));
    }
    // A supplied --plan-id is validated before anything is written:
    // the plan must exist and the record must name its dispatched
    // task. Recording never completes a plan — completion comes only
    // from the review recorded on the task by the launched reviewer.
    let _lock = journal::lock(context)?;
    let mut project = flags
        .value("project")
        .or(context.project.as_deref())
        .map(str::to_owned);
    if let Some(plan_id) = flags.value("plan-id") {
        let plan = find_plan(context, plan_id)?;
        if let Some(project) = project.as_deref()
            && project != plan.project_id
        {
            return Err(failure(
                ErrorCode::InvalidInput,
                &format!(
                    "dispatch record project {project} does not match plan {plan_id} project {} / dispatch record 的專案 {project} 與計畫 {plan_id} 的專案 {} 不符",
                    plan.project_id, plan.project_id
                ),
                "dispatch_record_project_mismatch",
            ));
        }
        project = Some(plan.project_id.clone());
        // Every dispatched task of the plan counts, not only the
        // first: a parallel plan records one task per part.
        let mut dispatched: Vec<String> = plan
            .parts
            .iter()
            .filter_map(|part| part.task_id.clone())
            .collect();
        if let Some(task_id) = &plan.task_id
            && !dispatched.contains(task_id)
        {
            dispatched.push(task_id.clone());
        }
        if !dispatched.iter().any(|task_id| task_id == &record.task_id) {
            return Err(failure(
                ErrorCode::InvalidInput,
                &format!(
                    "dispatch record task {} is not a dispatched task of plan {plan_id} (dispatched: {}); refusing telemetry for an undispatched task / dispatch record 的任務 {} 不是計畫 {plan_id} 已派發的任務（已派發：{}）；拒絕未派發任務的遙測",
                    record.task_id,
                    dispatched.join(", "),
                    record.task_id,
                    dispatched.join(", ")
                ),
                "dispatch_record_task_mismatch",
            ));
        }
    }
    let path = telemetry_path(context);
    let mut line = encode(&record, project.as_deref(), flags.value("plan-id"));
    let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
    let journal = journal::read(&path, "attempt_id")?;
    let mut replay = false;
    for previous in &journal.rows {
        if previous["project_id"] == line["project_id"]
            && previous["goal_id"] == record.goal_id
            && previous["task_id"] == record.task_id
            && previous["attempt_id"] == record.attempt_id
        {
            let saved = decode(previous);
            if saved.kind != record.kind {
                continue;
            }
            if saved != record || previous["plan_id"] != line["plan_id"] {
                return Err(failure(
                    ErrorCode::Conflict,
                    "attempt ID already has a different result / 此嘗試編號已記錄不同內容",
                    "dispatch_attempt_conflict",
                ));
            }
            if let Some(at) = previous["recorded_at_ms"].as_u64() {
                line["recorded_at_ms"] = at.into();
            }
            replay = true;
        }
    }
    if !replay {
        // A replay never moves a completion into a newer window.
        line["recorded_at_ms"] = now_ms().into();
        journal.append(&pin, &path, &line)?;
    }
    if flags.has("json") {
        writeln!(out, "{line}").map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "recorded attempt {} / 已記錄嘗試 {}",
            record.attempt_id, record.attempt_id
        )
        .map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

fn thresholds(flags: &Flags) -> Result<CapacityThresholds, WeftonError> {
    let invalid = || {
        failure(
            ErrorCode::InvalidInput,
            "use whole numbers for capacity thresholds and a positive window / 容量門檻須為非負整數，時間範圍須大於零",
            "dispatch_capacity_threshold",
        )
    };
    let minutes = |name: &str, default: u64| {
        flags.value(name).map_or(Ok(default), |s| {
            s.parse::<u64>()
                .ok()
                .filter(|&n| n <= u64::MAX / 60_000)
                .ok_or_else(invalid)
        })
    };
    let defaults = CapacityThresholds::default();
    let window = minutes(
        "throughput-window-minutes",
        defaults.throughput_window_minutes,
    )?;
    if window == 0 {
        return Err(invalid());
    }
    Ok(CapacityThresholds {
        idle_minutes: minutes("idle-minutes", defaults.idle_minutes)?,
        throughput_window_minutes: window,
        throughput_minimum: flags
            .value("throughput-minimum")
            .map_or(Ok(defaults.throughput_minimum), |s| {
                s.parse().map_err(|_| invalid())
            })?,
    })
}

#[derive(Default)]
struct Demand {
    queued: usize,
    idle: BTreeSet<(String, String)>,
}

impl Demand {
    fn observe(&mut self, plan: &PersistedPlan, catalog: &[CatalogModel], busy: &[String]) {
        let runtime = &plan.worker_runtime;
        let model = &plan.worker_model;
        if revalidate_route(catalog, "worker", runtime, model, &plan.worker_effort).is_err()
            || catalog::check_reserve(catalog, &plan.tier, runtime, model).is_err()
        {
            return;
        }
        let parts = plan
            .parts
            .iter()
            .filter(|part| part.state == "runnable" && part.task_id.is_none())
            .map(PlanPart::definition)
            .collect::<Vec<_>>();
        if parts.is_empty() {
            return;
        }
        let runnable = assess_dependency(&parts, busy).runnable_parts.len();
        self.queued += runnable;
        if runnable > 0
            && catalog.iter().any(|row| {
                &row.runtime == runtime && &row.model == model && usable(row) && row.load_count == 0
            })
        {
            self.idle.insert((runtime.clone(), model.clone()));
        }
    }
}

// A plan reserves a specific worker route. An idle seat on an unrelated
// runtime cannot serve it. Inspect current scopes without reserving any.
fn demand(context: &GlobalContext, selected: Option<&str>) -> Result<Demand, WeftonError> {
    let mut projects = BTreeMap::<String, Vec<PersistedPlan>>::new();
    for plan in read_plans(context)? {
        if selected.is_none_or(|id| id == plan.project_id) {
            projects
                .entry(plan.project_id.clone())
                .or_default()
                .push(plan);
        }
    }
    let mut sample = Demand::default();
    for (project, plans) in projects {
        if !plans.iter().any(|p| p.status == "planned") {
            continue;
        }
        with_services(context, Some(&project), |set, handles| {
            let catalog = live_catalog(set, handles, &project, "worker")?;
            let mut busy = Vec::new();
            for active in plans
                .iter()
                .filter(|p| matches!(p.status.as_str(), "launching" | "launched" | "reviewing"))
            {
                for part in active.parts.iter().filter(|p| p.state != "queued_conflict") {
                    let task = part.task_id.as_ref().or(active
                        .task_id
                        .as_ref()
                        .filter(|_| active.status != "launching"));
                    if task.is_some_and(|id| {
                        task_review(set, &project, id).is_ok_and(|row| {
                            matches!(row.state.as_str(), "DONE" | "FAILED" | "CANCELLED")
                        })
                    }) {
                        continue;
                    }
                    busy.extend(part.files.iter().cloned());
                }
            }
            for plan in plans.iter().filter(|p| p.status == "planned") {
                let Ok(brief) =
                    wefton_messages::task_lifecycle::parse_task_brief(plan.goal.as_bytes())
                else {
                    continue;
                };
                if plan.brief_sha256.as_ref() != Some(&brief.sha256)
                    || (plan.brief_origin == "create" && plan.brief_task_id.is_none())
                    || plan
                        .brief_task_id
                        .as_ref()
                        .is_some_and(|id| task_brief(set, &project, id).as_ref() != Ok(&plan.goal))
                {
                    continue;
                }
                sample.observe(plan, &catalog, &busy);
            }
            Ok(())
        })?;
    }
    Ok(sample)
}

#[derive(Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Observation {
    idle_since: Option<u64>,
    queued_since: Option<u64>,
    idle: bool,
    low_throughput: bool,
}

fn observation_path(context: &GlobalContext, selected: Option<&str>) -> std::path::PathBuf {
    let key = selected.map_or_else(
        || "all".into(),
        |id| wefton_foundation::sha256_hex(id.as_bytes()),
    );
    context
        .data_dir
        .join("dispatcher")
        .join(format!("capacity-{key}.json"))
}

// The dispatch lock serializes readers with audit transitions and replacement.
fn observe(
    context: &GlobalContext,
    selected: Option<&str>,
    sample: &Demand,
    limits: CapacityThresholds,
    records: &[AttemptRecord],
    stored: &[&serde_json::Value],
) -> Result<CapacitySignals, WeftonError> {
    let path = observation_path(context, selected);
    let previous: Observation = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            failure(
                ErrorCode::IntegrityFailure,
                "capacity observation is corrupt / 容量觀測紀錄損毀",
                "dispatch_capacity_corrupt",
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Observation::default(),
        Err(e) => return Err(io_failure(e)),
    };
    let clocks = CapacityClocks {
        idle_since: previous.idle_since,
        queued_since: previous.queued_since,
    };
    let signals = capacity_signals(
        now_ms(),
        clocks,
        limits,
        sample.queued,
        sample.idle.len(),
        records.iter().zip(stored).map(|(r, row)| {
            (
                row["project_id"].as_str(),
                r,
                row["recorded_at_ms"].as_u64(),
            )
        }),
    );
    let next = Observation {
        idle_since: signals.clocks.idle_since,
        queued_since: signals.clocks.queued_since,
        idle: signals.idle,
        low_throughput: signals.low_throughput,
    };
    if previous == next {
        return Ok(signals);
    }
    for (kind, old, new, since) in [
        (
            "idle_capacity",
            previous.idle,
            next.idle,
            next.idle_since.or(previous.idle_since),
        ),
        (
            "throughput",
            previous.low_throughput,
            next.low_throughput,
            next.queued_since.or(previous.queued_since),
        ),
    ] {
        if old == new {
            continue;
        }
        use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
        let audit = wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: context.data_dir.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(10),
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            },
        );
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n));
        let event = sanitize_audit_event(
            "system:dispatcher",
            if new {
                "dispatch.capacity.warn"
            } else {
                "dispatch.capacity.clear"
            },
            &JsonValue::Object(
                [(
                    "projectId".into(),
                    selected.map_or(JsonValue::Null, |id| JsonValue::String(id.into())),
                )]
                .into(),
            ),
            &JsonValue::Null,
            &JsonValue::Object(
                [
                    ("kind".into(), JsonValue::String(kind.into())),
                    ("since".into(), since.map_or(JsonValue::Null, number)),
                    ("queued".into(), number(sample.queued as u64)),
                    ("idle_seats".into(), number(sample.idle.len() as u64)),
                    ("completions".into(), number(signals.completions as u64)),
                ]
                .into(),
            ),
            &wefton_foundation::redact::held_value_registry(),
        )?;
        audit.append(&event, &mut |_| {})?;
    }
    let bytes = serde_json::to_vec(&next).expect("primitive observation");
    let temp = path.with_extension(wefton_foundation::core_ids::opaque_id_text(
        &wefton_foundation::core_ids::new_id("tmp")?,
    ));
    let mut file = std::fs::File::create_new(&temp).map_err(io_failure)?;
    if let Err(e) = file
        .write_all(&wefton_foundation::redact::scrub_bytes(&bytes))
        .and_then(|_| file.sync_all())
        .and_then(|_| std::fs::rename(&temp, &path))
    {
        let _ = std::fs::remove_file(&temp);
        return Err(io_failure(e));
    }
    Ok(signals)
}

pub(super) fn telemetry(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::DISPATCH_TELEMETRY,
    )?;
    let limits = thresholds(&flags)?;
    let selected = flags.value("project").or(context.project.as_deref());
    let _lock = journal::lock(context)?;
    let journal = journal::read(&telemetry_path(context), "attempt_id")?;
    let folded = super::retention::SummaryFold::load(
        &context.data_dir.join("dispatcher/telemetry-summary.json"),
    )?;
    let mut pending = folded.pending_keys(journal.generation);
    let mut unfolded = Vec::new();
    let stored = journal
        .rows
        .iter()
        .filter(|row| selected.is_none_or(|id| row["project_id"] == id))
        .collect::<Vec<_>>();
    for (row, keys) in journal.rows.iter().zip(&journal.fold_keys) {
        if !pending.take(keys) && selected.is_none_or(|id| row["project_id"] == id) {
            unfolded.push(decode(row));
        }
    }
    let records = stored.iter().map(|row| decode(row)).collect::<Vec<_>>();
    let summary = first_pass_scoped(
        records
            .iter()
            .zip(&stored)
            .map(|(r, row)| (row["project_id"].as_str(), r)),
    );
    // Rows the prune folded away survive as lifetime counters: the
    // optimiser table merges them back in, while the per-task first-pass
    // rate is computed over the retained rows only and labeled as such.
    let table = merge_optimiser(&unfolded, &optimiser_table(&unfolded), &folded, selected);
    let retained = |verdict: fn(&str) -> bool| {
        unfolded
            .iter()
            .filter(|r| r.kind == AttemptKind::Review && verdict(&r.verdict))
            .count() as u64
    };
    let (folded_attempts, folded_pass, folded_fail, folded_inconclusive) =
        folded_scoped(&folded, selected);
    let lifetime = serde_json::json!({
        "attempts": unfolded.len() as u64 + folded_attempts,
        "pass": retained(|verdict| verdict == "PASS") + folded_pass,
        "fail": retained(|verdict| verdict == "FAIL") + folded_fail,
        "inconclusive": retained(|verdict| !matches!(verdict, "PASS" | "FAIL")) + folded_inconclusive,
    });
    let sample = demand(context, selected)?;
    let signals = observe(context, selected, &sample, limits, &records, &stored)?;
    if flags.has("json") {
        let attempts = records
            .iter()
            .zip(&stored)
            .map(|(record, row)| {
                encode(record, row["project_id"].as_str(), row["plan_id"].as_str())
            })
            .collect::<Vec<_>>();
        let value = serde_json::json!({
            "attempts": attempts,
            "capacity":{
                "idle_capacity":{"active":signals.idle,"since":signals.clocks.idle_since,"queued":sample.queued,"idle_seats":sample.idle.len()},
                "throughput":{"active":signals.low_throughput,"completions":signals.completions,"window_minutes":limits.throughput_window_minutes,"minimum":limits.throughput_minimum}
            },
            "first_pass": {"tasks": summary.tasks, "pass": summary.pass, "fail": summary.fail, "inconclusive": summary.inconclusive, "inconclusive_attempts": summary.inconclusive_attempts, "rate_percent": summary.rate_percent, "window": "retained"},
            "optimiser_table": table,
            "lifetime": lifetime,
        });
        writeln!(out, "{value}").map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    if signals.idle {
        writeln!(out,"idle_capacity: {} queued, {} idle seats for at least {} minutes / 閒置容量：{} 項工作排隊，{} 個席位閒置至少 {} 分鐘",sample.queued,sample.idle.len(),limits.idle_minutes,sample.queued,sample.idle.len(),limits.idle_minutes).map_err(io_failure)?;
    }
    if signals.low_throughput {
        writeln!(out,"throughput: {} completions in {} minutes, minimum {} / 產能偏低：{} 分鐘內完成 {} 項，最低要求 {} 項",signals.completions,limits.throughput_window_minutes,limits.throughput_minimum,limits.throughput_window_minutes,signals.completions,limits.throughput_minimum).map_err(io_failure)?;
    }
    writeln!(out, "goal_id | task_id | attempt_id | kind | runtime | model | effort | tier | wall_s | verdict | quota_pct | cost_usd").map_err(io_failure)?;
    for record in &records {
        writeln!(
            out,
            "{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}",
            record.goal_id,
            record.task_id,
            record.attempt_id,
            record.kind.name(),
            record.runtime,
            record.model,
            record.effort.as_deref().unwrap_or("unset"),
            record.tier,
            record.wall_seconds,
            record.verdict,
            record
                .quota_pct
                .map(|v| format!("{v}"))
                .unwrap_or_else(|| "-".into()),
            record
                .cost_usd
                .map(|v| format!("{v}"))
                .unwrap_or_else(|| "-".into()),
        )
        .map_err(io_failure)?;
    }
    writeln!(
        out,
        "first-pass rate per task over retained rows (older rows are folded into lifetime totals below) / 每任務首審通過率（僅保留列；較舊列已併入下方累計）：{}% (pass {}, fail {}, inconclusive {} shown separately / 無結論 {} 另外列出)",
        summary
            .rate_percent
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "-".into()),
        summary.pass,
        summary.fail,
        summary.inconclusive,
        summary.inconclusive,
    )
    .map_err(io_failure)?;
    writeln!(
        out,
        "lifetime totals including folded rows / 含已彙總列的累計：attempts {} | pass {} | fail {} | inconclusive {}",
        lifetime["attempts"].as_u64().unwrap_or(0),
        lifetime["pass"].as_u64().unwrap_or(0),
        lifetime["fail"].as_u64().unwrap_or(0),
        lifetime["inconclusive"].as_u64().unwrap_or(0),
    )
    .map_err(io_failure)?;
    writeln!(
        out,
        "inconclusive attempts (all, including retried tasks) / 無結論嘗試總數（含已重試任務）：{}",
        summary.inconclusive_attempts
    )
    .map_err(io_failure)?;
    writeln!(out, "optimiser table (rule-based routing input, lifetime totals including folded rows; no automatic learning yet) / 最佳化輸入表（累計含已彙總列；目前僅規則路由，尚無自動學習）：").map_err(io_failure)?;
    for row in &table {
        writeln!(
            out,
            "{} | {} | {} | {} | attempts {} | pass {} | fail {} | inconclusive {} | avg_wall_s {:.1} | avg_quota_pct {} | total_cost_usd {}",
            row["tier"].as_str().unwrap_or(""),
            row["runtime"].as_str().unwrap_or(""),
            row["model"].as_str().unwrap_or(""),
            row["effort"].as_str().unwrap_or(""),
            row["attempts"].as_u64().unwrap_or(0),
            row["pass"].as_u64().unwrap_or(0),
            row["fail"].as_u64().unwrap_or(0),
            row["inconclusive"].as_u64().unwrap_or(0),
            row["avg_wall_seconds"].as_f64().unwrap_or(0.0),
            row["avg_quota_pct"]
                .as_f64()
                .map(|v| format!("{v:.1}"))
                .unwrap_or_else(|| "-".into()),
            row["total_cost_usd"]
                .as_f64()
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "-".into())
        )
        .map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

/// One optimiser group: tier, runtime, model and effort, with an unset
/// effort spelled "unset" (the same key `optimiser_table` groups by).
type OptimiserKey = (String, String, String, String);

/// Merge retained optimiser rows with the folded lifetime counters, keyed
/// by tier, runtime, model and effort. Counts come from the canonical
/// `optimiser_table`; sums are recomputed from the raw records so no
/// average is ever reversed, and pruned rows still count through the fold.
/// Folded lifetime counters for one project filter: an answer for A never
/// counts B. The bucket key starts with the project id, so the filter is a
/// prefix match on the stored keys.
fn folded_scoped(
    folded: &super::retention::SummaryFold,
    selected: Option<&str>,
) -> (u64, u64, u64, u64) {
    let mut attempts = 0;
    let mut pass = 0;
    let mut fail = 0;
    let mut inconclusive = 0;
    for (key, bucket) in &folded.buckets {
        if selected.is_some_and(|id| super::retention::bucket_parts(key).0 != id) {
            continue;
        }
        attempts += bucket.attempts;
        pass += bucket.pass;
        fail += bucket.fail;
        inconclusive += bucket.inconclusive;
    }
    (attempts, pass, fail, inconclusive)
}

fn merge_optimiser(
    records: &[wefton_dispatcher_rules::telemetry::AttemptRecord],
    rows: &[wefton_dispatcher_rules::telemetry::OptimiserRow],
    folded: &super::retention::SummaryFold,
    selected: Option<&str>,
) -> Vec<serde_json::Value> {
    use std::collections::BTreeMap;
    #[derive(Default)]
    struct Agg {
        attempts: u64,
        pass: u64,
        fail: u64,
        inconclusive: u64,
        wall: u128,
        quota_sum: f64,
        quota_n: u64,
        cost_sum: f64,
        cost_n: u64,
    }
    let mut merged: BTreeMap<OptimiserKey, Agg> = BTreeMap::new();
    for row in rows {
        let agg = merged
            .entry((
                row.tier.clone(),
                row.runtime.clone(),
                row.model.clone(),
                row.effort.clone(),
            ))
            .or_default();
        agg.attempts += row.attempts;
        agg.pass += row.pass;
        agg.fail += row.fail;
        agg.inconclusive += row.inconclusive;
    }
    // Same grouping key as `optimiser_table`: tier, runtime, model, effort
    // with an unset effort spelled "unset".
    for record in records {
        let Some(agg) = merged.get_mut(&(
            record.tier.clone(),
            record.runtime.clone(),
            record.model.clone(),
            record.effort.clone().unwrap_or_else(|| "unset".into()),
        )) else {
            continue;
        };
        agg.wall += u128::from(record.wall_seconds);
        if let Some(quota) = record.quota_pct
            && quota.is_finite()
        {
            agg.quota_sum += quota;
            agg.quota_n += 1;
        }
        if let Some(cost) = record.cost_usd
            && cost.is_finite()
            && cost >= 0.0
        {
            agg.cost_sum += cost;
            agg.cost_n += 1;
        }
    }
    for (key, bucket) in &folded.buckets {
        let (project, tier, runtime, model, effort) = super::retention::bucket_parts(key);
        if selected.is_some_and(|id| project != id) {
            continue;
        }
        let entry = merged
            .entry((tier.into(), runtime.into(), model.into(), effort.into()))
            .or_default();
        entry.attempts += bucket.attempts;
        entry.pass += bucket.pass;
        entry.fail += bucket.fail;
        entry.inconclusive += bucket.inconclusive;
        entry.wall += u128::from(bucket.wall_seconds);
        entry.quota_sum += bucket.quota_sum;
        entry.quota_n += bucket.quota_n;
        entry.cost_sum += bucket.cost_sum;
        entry.cost_n += bucket.cost_n;
    }
    merged
        .into_iter()
        .map(|((tier, runtime, model, effort), agg)| {
            serde_json::json!({
                "tier": tier,
                "runtime": runtime,
                "model": model,
                "effort": effort,
                "attempts": agg.attempts,
                "pass": agg.pass,
                "fail": agg.fail,
                "inconclusive": agg.inconclusive,
                "avg_wall_seconds": if agg.attempts > 0 { agg.wall as f64 / agg.attempts as f64 } else { 0.0 },
                "avg_quota_pct": if agg.quota_n > 0 { Some(agg.quota_sum / agg.quota_n as f64) } else { None },
                "total_cost_usd": if agg.cost_n > 0 { Some(agg.cost_sum) } else { None },
            })
        })
        .collect()
}

pub(super) fn check(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse(
        argv.get(1..).unwrap_or_default(),
        &["actor", "project", "tier", "elapsed-minutes"],
        &["json"],
    )?;
    let tier_text = flags
        .value("tier")
        .ok_or_else(|| usage("dispatch check needs --tier and --elapsed-minutes / dispatch check 需要 --tier 與 --elapsed-minutes"))?;
    let tier = Tier::parse(tier_text).ok_or_else(|| {
        usage("dispatch check --tier must be T0, T1, T2 or T3 / --tier 須為 T0、T1、T2 或 T3")
    })?;
    let tier_name = tier_text.to_ascii_uppercase();
    let elapsed: u64 = flags
        .value("elapsed-minutes")
        .ok_or_else(|| usage("dispatch check needs --tier and --elapsed-minutes / dispatch check 需要 --tier 與 --elapsed-minutes"))?
        .parse()
        .map_err(|_| usage("dispatch check --elapsed-minutes must be a whole number / --elapsed-minutes 須為整數"))?;
    let overdue = check_overdue(tier, elapsed).map(|message| {
        if tier_name == "T0" {
            message.replace("T1", "T0")
        } else {
            message
        }
    });
    if let Some(message) = &overdue {
        let _lock = journal::lock(context)?;
        let path = context.data_dir.join("dispatcher/overdue.jsonl");
        let event = serde_json::json!({
            "project_id":flags.value("project").or(context.project.as_deref()),"tier":tier_name,
            "elapsed_minutes":elapsed,"limit_minutes":tier.wall_clock_minutes(),
            "message":message,"observed_at_ms":now_ms(),
        });
        let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
        journal::read(&path, "tier")?.append(&pin, &path, &event)?;
    }
    if flags.has("json") {
        let value = serde_json::json!({
            "tier": tier_name,
            "elapsed_minutes": elapsed,
            "limit_minutes": tier.wall_clock_minutes(),
            "overdue": overdue.is_some(),
            "message": overdue,
        });
        writeln!(out, "{value}").map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    match overdue {
        Some(message) => {
            writeln!(out, "check-in needed / 需要確認進度：{message}").map_err(io_failure)?;
        }
        None => {
            writeln!(
                out,
                "within limit / 仍在時限內：{} elapsed {} min, limit {} min",
                tier_name,
                elapsed,
                tier.wall_clock_minutes()
            )
            .map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

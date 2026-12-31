//! `wefton review ledger <query|explain|export|verify>`.
//!
//! Human output is one bilingual block per result (English then 繁體中文,
//! no internal ids); `--json` carries the machine-readable detail.

use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{failure, inputs_of, io_failure, with_services};
use crate::n01_commands::review_support::{Flags, agents_of, text, usage};
#[cfg(windows)]
use crate::n01_commands::review_support::{failure, io_failure};
#[cfg(windows)]
use crate::win_check::{win_inputs_of as inputs_of, win_with_services as with_services};

fn ledger_flags(sub: &str) -> Option<&'static [wefton_feature_ports::commands::flags::Flag]> {
    use wefton_feature_ports::commands::flags;
    match sub {
        "query" => Some(flags::REVIEW_LEDGER_QUERY),
        "explain" => Some(flags::REVIEW_LEDGER_EXPLAIN),
        "export" => Some(flags::REVIEW_LEDGER_EXPORT),
        "verify" => Some(flags::REVIEW_LEDGER_VERIFY),
        _ => None,
    }
}

fn json_enabled(flags: &Flags, context: &GlobalContext) -> bool {
    flags.has("json") || context.json_output
}

fn write_json(out: &mut dyn Write, value: &JsonValue) -> Result<(), WeftonError> {
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(value)
    )
    .map_err(io_failure)
}

fn from_serde(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
        serde_json::Value::Number(number) => number
            .as_u64()
            .map(|value| JsonValue::Number(JsonNumber::from_u64(value)))
            .or_else(|| {
                number
                    .as_i64()
                    .map(|value| JsonValue::Number(JsonNumber::from_i64(value)))
            })
            .or_else(|| {
                number
                    .as_f64()
                    .map(|value| JsonValue::Number(JsonNumber::Float(value)))
            })
            .unwrap_or(JsonValue::Null),
        serde_json::Value::String(text) => JsonValue::String(text),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.into_iter().map(from_serde).collect())
        }
        serde_json::Value::Object(map) => JsonValue::Object(
            map.into_iter()
                .map(|(key, value)| (key, from_serde(value)))
                .collect(),
        ),
    }
}

/// Prepare the completion anchor (verify first; refusal is audited inside)
/// for a close to commit in its own transaction.
#[cfg(target_os = "linux")]
pub(crate) fn prepare_named_completion(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task: &str,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    Ok(wefton_review::review::run_ledger::prepare_completion(
        store,
        project,
        task,
        execution.clock.now(),
    )?
    .changes)
}

fn chain_refusal_reason(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason)) if reason.starts_with("ledger_chain")
            || reason == "ledger_anchor_mismatch"
    )
}

/// The one line an export prints when a completed run no longer matches
/// the snapshot sealed at its completion.
fn sealed_run_changed_line(out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    writeln!(
        out,
        "Export refused: this run was changed after it was completed and sealed; its records no longer match the seal, so nothing was exported or sealed again. / 拒絕匯出：此執行在完成並封存後遭到變更，記錄與封存不符，因此未匯出也未重新封存。"
    )
    .map_err(io_failure)?;
    Ok(ExitCode::RuntimeFailure)
}

fn sealed_run_changed(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason)) if reason == "ledger_anchor_mismatch"
    )
}

/// The row a failed verification named as not linked in the run's chain.
pub(crate) fn unlinked_row(error: &WeftonError) -> Option<&str> {
    match error.details.get("unlinkedRow") {
        Some(JsonValue::String(row)) => Some(row.as_str()),
        _ => None,
    }
}

/// The one line a close prints when the run's verification refuses it.
#[cfg(target_os = "linux")]
pub(crate) fn close_refused_message(task: &str, project: &str) -> String {
    let inspect =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "ledger", "query"])
            .flag("task", task)
            .flag("project", project);
    // No internal row names in text (the row stays under
    // `unlinkedRow` for machines); the line names the inspection command.
    format!(
        "Run verification failed before close: a run record is not linked in the run's chain; nothing was closed. Inspect: {inspect}; the chain needs manual repair. / 執行記錄驗證失敗：某筆執行記錄未連結在此執行的鏈中，關閉前已拒絕，未提交任何變更。請檢查：{inspect}；鏈結需手動修復。"
    )
}

fn chain_refused_line(
    out: &mut dyn Write,
    task: &str,
    project: &str,
) -> Result<ExitCode, WeftonError> {
    let inspect =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "ledger", "query"])
            .flag("task", task)
            .flag("project", project);
    writeln!(
        out,
        "Run verification failed: a run record is not linked in the run's chain, so nothing was exported or sealed. Inspect: {inspect}; the chain needs manual repair. / 執行驗證失敗：某筆執行記錄未連結在此執行的鏈中，因此未匯出也未封存任何資料。請檢查：{inspect}；鏈結需手動修復。"
    )
    .map_err(io_failure)?;
    Ok(ExitCode::RuntimeFailure)
}

pub(super) fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let sub = args.get(2).map(String::as_str).ok_or_else(|| {
        usage("review ledger needs query, explain, export or verify / review ledger 需要 query、explain、export 或 verify")
    })?;
    let declared = ledger_flags(sub)
        .ok_or_else(|| usage("unknown review ledger operation / 未知的 review ledger 操作"))?;
    let mut flags = Flags::parse_with(
        &args[3..],
        |name| {
            use wefton_feature_ports::commands::flags::find;
            find(declared, name).map(|flag| flag.value.is_some())
        },
        |name| {
            use wefton_feature_ports::commands::flags::find;
            find(declared, name).is_some_and(|flag| flag.repeatable)
        },
    )?;
    flags.translate_paths(declared)?;
    if !flags.words.is_empty() {
        return Err(usage(
            "review ledger takes options only, no positional arguments / review ledger 只接受選項，不接受位置參數",
        ));
    }
    if let Some(missing) =
        wefton_feature_ports::commands::flags::missing_required(declared, |name| {
            flags.value(name).is_some()
        })
    {
        return Err(usage(&format!(
            "review ledger {sub} requires --{missing} / review ledger {sub} 需要 --{missing}"
        )));
    }
    match sub {
        "query" => run_query(&flags, context, out),
        "explain" => run_explain(&flags, context, out),
        "export" => run_export(&flags, context, out),
        "verify" => run_verify(&flags, context, out),
        _ => Err(usage(
            "unknown review ledger operation / 未知的 review ledger 操作",
        )),
    }
}

fn purpose_of(
    value: Option<&str>,
) -> Result<wefton_review::review::ledger_query::LedgerPurposeFilter, WeftonError> {
    use wefton_review::review::ledger_query::LedgerPurposeFilter;
    match value.unwrap_or("all") {
        "all" => Ok(LedgerPurposeFilter::All),
        "production" => Ok(LedgerPurposeFilter::Production),
        "evaluation" => Ok(LedgerPurposeFilter::Evaluation),
        "optimization_review" => Ok(LedgerPurposeFilter::OptimizationReview),
        "historical" => Ok(LedgerPurposeFilter::Historical),
        _ => Err(usage(
            "review ledger query --purpose must be all, production, evaluation, optimization_review or historical / --purpose 必須是 all、production、evaluation、optimization_review 或 historical",
        )),
    }
}

fn run_query(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let project = flags.project_required(context)?;
    let limit = match flags.value("limit") {
        None => None,
        Some(raw) => Some(raw.parse::<u32>().map_err(|_| {
            usage("review ledger query --limit must be a number / --limit 必須是數字")
        })?),
    };
    let input = wefton_review::review::ledger_query::LedgerQuery {
        project_id: project.clone(),
        task: flags.value("task").map(str::to_owned),
        batch: flags.value("batch").map(str::to_owned),
        purpose: purpose_of(flags.value("purpose"))?,
        orphan_findings: false,
        archived: false,
        cursor: flags.value("cursor").map(str::to_owned),
        limit,
        json: json_enabled(flags, context),
        actor: flags.value("actor").map(str::to_owned),
    };
    let page = with_services(context, Some(&project), |set, _| {
        let (state, execution) = inputs_of(set)?;
        let store = state.state.project_store(&project)?;
        match wefton_review::review::ledger_query::query(&input, execution.clock.now(), store)? {
            wefton_review::review::ledger_query::LedgerQueryOutcome::Page(page) => Ok(page),
            wefton_review::review::ledger_query::LedgerQueryOutcome::Pending { .. } => {
                Err(failure(
                    ErrorCode::Unsupported,
                    "ledger query did not finish in this release",
                    "ledger_pending_unsupported",
                ))
            }
        }
    })?;
    if json_enabled(flags, context) {
        write_json(out, &wefton_review::review::ledger_query::page_json(&page))?;
        return Ok(ExitCode::Success);
    }
    let total = page.rows.len();
    for (index, event) in page.rows.iter().enumerate() {
        let verdict = match event.verdict {
            wefton_review_rules::review_directives::Verdict::Pass => "PASS",
            wefton_review_rules::review_directives::Verdict::Fail => "FAIL",
        };
        writeln!(
            out,
            "Review {}/{}: round {}, verdict {}, {} findings / 審查 {}/{}：第 {} 輪，結果 {}，{} 項發現",
            index + 1,
            total,
            event.round,
            verdict,
            event.finding_count,
            index + 1,
            total,
            event.round,
            verdict,
            event.finding_count,
        )
        .map_err(io_failure)?;
    }
    let rate = page
        .stats
        .first_pass_review_rate
        .map_or("n/a".to_string(), |rate| format!("{:.0}%", rate * 100.0));
    let rate_zh = page
        .stats
        .first_pass_review_rate
        .map_or("無資料".to_string(), |rate| {
            format!("{:.0}%", rate * 100.0)
        });
    let rounds = page
        .stats
        .avg_rework_rounds
        .map_or("n/a".to_string(), |rounds| format!("{rounds:.1}"));
    let rounds_zh = page
        .stats
        .avg_rework_rounds
        .map_or("無資料".to_string(), |rounds| format!("{rounds:.1}"));
    writeln!(
        out,
        "Tasks reviewed: {}, first-pass rate {}, avg rework rounds {}, escalations {} / 已審查任務：{}，首輪通過率 {}，平均重工輪數 {}，升級 {}",
        page.stats.reviewed_tasks,
        rate,
        rounds,
        page.stats.escalations,
        page.stats.reviewed_tasks,
        rate_zh,
        rounds_zh,
        page.stats.escalations,
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

fn tier_text(tier: Option<&wefton_feature_ports::model_choice::Tier>) -> &'static str {
    use wefton_feature_ports::model_choice::Tier;
    match tier {
        None => "none",
        Some(Tier::Top) => "top",
        Some(Tier::Working) => "working",
        Some(Tier::Light) => "light",
        Some(Tier::High) => "high",
        Some(Tier::Mid) => "mid",
        Some(Tier::Low) => "low",
    }
}

fn tier_text_zh(tier: Option<&wefton_feature_ports::model_choice::Tier>) -> &'static str {
    match tier {
        None => "無",
        Some(_) => tier_text(tier),
    }
}

fn explanation_json(
    choice: &wefton_feature_ports::model_choice::AdmittedChoice,
    explanation: &wefton_models::explain::Explanation,
) -> JsonValue {
    let optional = |value: Option<&String>| match value {
        Some(value) => JsonValue::String(value.clone()),
        None => JsonValue::Null,
    };
    JsonValue::Object(
        [
            ("choice_id".to_string(), text(&explanation.choice_id)),
            (
                "runtime".to_string(),
                text(&explanation.effective.runtime_key),
            ),
            (
                "model".to_string(),
                optional(explanation.effective.model.as_ref()),
            ),
            (
                "effort".to_string(),
                optional(explanation.effective.effort.as_ref()),
            ),
            (
                "tier".to_string(),
                text(tier_text(explanation.recommended_tier.as_ref())),
            ),
            ("why".to_string(), text(&explanation.why)),
            ("next_action".to_string(), text(&explanation.next_action)),
            (
                "override_ref".to_string(),
                optional(explanation.override_ref.as_ref()),
            ),
            (
                "policy_revision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(explanation.policy_revision)),
            ),
            (
                "evidence_refs".to_string(),
                JsonValue::Array(
                    explanation
                        .evidence_refs
                        .iter()
                        .map(|entry| text(entry))
                        .collect(),
                ),
            ),
            ("task_id".to_string(), optional(choice.task_id.as_ref())),
            ("run_id".to_string(), text(&choice.run_id)),
        ]
        .into(),
    )
}

fn run_explain(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let project = flags.project_required(context)?;
    let task = flags.value("task").ok_or_else(|| {
        usage("review ledger explain requires --task / review ledger explain 需要 --task")
    })?;
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .unwrap_or_else(|| "system:wefton".to_string());
    let view = with_services(context, Some(&project), |set, handles| {
        let (state, _) = inputs_of(set)?;
        let choices = wefton_models::explain::model_choice_service(state.state.clone());
        let agents = agents_of(handles)?;
        wefton_models::explain::models_choice(
            &project,
            &wefton_feature_ports::model_choice::ChoiceSelector::Task(task.to_string()),
            &actor,
            &choices,
            agents.as_ref(),
            state.state.as_ref(),
        )
    })?;
    let mut pairs: Vec<(
        &wefton_feature_ports::model_choice::AdmittedChoice,
        &wefton_models::explain::Explanation,
    )> = view.choices.iter().zip(view.explanations.iter()).collect();
    if let Some(choice) = flags.value("choice") {
        pairs.retain(|(admitted, _)| admitted.choice_id == choice);
        if pairs.is_empty() {
            return Err(failure(
                ErrorCode::NotFound,
                "no admitted choice matches the selector",
                "choice_not_found",
            ));
        }
    }
    if json_enabled(flags, context) {
        let choices: Vec<JsonValue> = pairs
            .iter()
            .map(|(choice, explanation)| explanation_json(choice, explanation))
            .collect();
        write_json(
            out,
            &JsonValue::Object(
                [
                    ("project".to_string(), text(&project)),
                    ("task".to_string(), text(task)),
                    ("choices".to_string(), JsonValue::Array(choices)),
                ]
                .into(),
            ),
        )?;
        return Ok(ExitCode::Success);
    }
    for (_, explanation) in &pairs {
        writeln!(
            out,
            "Model choice / 模型選擇：{} at effort {} / 努力程度 {}",
            display_choice(&explanation.effective),
            explanation.effective.effort.as_deref().unwrap_or("none"),
            explanation.effective.effort.as_deref().unwrap_or("無"),
        )
        .map_err(io_failure)?;
        writeln!(out, "Why / 原因：{}", explanation.why).map_err(io_failure)?;
        writeln!(
            out,
            "Tier / 層級：{} / {}",
            tier_text(explanation.recommended_tier.as_ref()),
            tier_text_zh(explanation.recommended_tier.as_ref()),
        )
        .map_err(io_failure)?;
        writeln!(out, "Next action / 下一步：{}", explanation.next_action).map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

fn display_choice(effective: &wefton_feature_ports::model_choice::EffectiveChoice) -> String {
    match effective.model.as_deref() {
        Some(model) => format!("{}/{}", effective.runtime_key, model),
        None => effective.runtime_key.clone(),
    }
}

const CHAIN_SCOPE_EN: &str = "Some task, message and agent fields are not chained when written; their earlier history is not in the record.";
const CHAIN_SCOPE_ZH: &str = "部分任務、訊息和代理欄位在寫入時未納入鏈結；其更早的歷史不在紀錄中。";

fn not_chained_at_write() -> JsonValue {
    JsonValue::Array(
        ["tasks", "messages", "agents"]
            .into_iter()
            .map(text)
            .collect(),
    )
}

fn run_export(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let project = flags.project_required(context)?;
    let task = flags.value("task").ok_or_else(|| {
        usage("review ledger export requires --task / review ledger export 需要 --task")
    })?;
    let dest = flags.value("out").ok_or_else(|| {
        usage("review ledger export requires --out / review ledger export 需要 --out")
    })?;
    // Export never seals. A completed run is exported as the snapshot its
    // completion sealed, after the live records are verified against that
    // seal; an open run is exported as it stands, labeled not sealed.
    let export = match with_services(context, Some(&project), |set, _| {
        let (state, execution) = inputs_of(set)?;
        let store = state.state.project_store(&project)?;
        if store.get("tasks", task)?.is_none() {
            return Err(failure(
                ErrorCode::NotFound,
                "run not found / 找不到執行",
                "ledger_task_missing",
            ));
        }
        wefton_review::review::run_ledger::export_run(store, &project, task, execution.clock.now())
    }) {
        Ok(export) => export,
        Err(error) if sealed_run_changed(&error) => return sealed_run_changed_line(out),
        Err(error) if chain_refusal_reason(&error) => {
            return chain_refused_line(out, task, &project);
        }
        Err(error) => return Err(error),
    };
    let open = !export.sealed;
    let (tip, count, not_recorded, later, after_completion) = (
        export.tip,
        export.count,
        export.turns_not_recorded,
        export.later_records,
        export.after_completion.len() as u64,
    );
    let mut bundle = export.bundle;
    if let JsonValue::Object(header) = &mut bundle {
        header.insert("sealed".to_string(), JsonValue::Bool(!open));
    }
    let payload = format!(
        "{}\n",
        wefton_storage::st_audit_log::canonical_json(&bundle)
    );
    std::fs::write(
        dest,
        wefton_foundation::redact::scrub_bytes(payload.as_bytes()),
    )
    .map_err(|_| {
        failure(
            ErrorCode::IoError,
            "cannot write the export bundle / 無法寫入匯出檔",
            "ledger_export_write",
        )
    })?;
    if json_enabled(flags, context) {
        write_json(
            out,
            &JsonValue::Object(
                [
                    (
                        "records".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(count)),
                    ),
                    ("tip".to_string(), JsonValue::String(tip)),
                    ("out".to_string(), text(dest)),
                    ("sealed".to_string(), JsonValue::Bool(!open)),
                    ("not_chained_at_write".to_string(), not_chained_at_write()),
                    (
                        "turns_not_recorded".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(not_recorded)),
                    ),
                    (
                        "records_after_seal".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(later)),
                    ),
                    (
                        "after_completion_records".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(after_completion)),
                    ),
                ]
                .into(),
            ),
        )?;
        return Ok(ExitCode::Success);
    }
    // One line: what was exported, then any stated gap.
    let (mut english, mut chinese) = if open {
        (
            format!("Exported {count} records to {dest} (open - not sealed)."),
            format!("已匯出 {count} 筆記錄至 {dest}（開放中 - 未封存）。"),
        )
    } else {
        (
            format!("Exported {count} records to {dest} (sealed at completion)."),
            format!("已匯出 {count} 筆記錄至 {dest}（完成時已封存）。"),
        )
    };
    english.push_str(&format!(" {CHAIN_SCOPE_EN}"));
    chinese.push_str(CHAIN_SCOPE_ZH);
    if not_recorded > 0 {
        english.push_str(&format!(
            " Turn evidence not recorded: {not_recorded} turn record(s) of this project name no task and are attributed to no run."
        ));
        chinese.push_str(&format!(
            "回合證據未記錄：此專案有 {not_recorded} 筆回合記錄未標明任務，不歸屬於任何執行。"
        ));
    }
    if after_completion > 0 {
        english.push_str(&format!(
            " {after_completion} record(s) written after completion are listed in the after-completion section of this export."
        ));
        chinese.push_str(&format!(
            "完成後寫入的 {after_completion} 筆記錄列於此匯出的完成後區段。"
        ));
    } else if later > 0 {
        english.push_str(&format!(
            " {later} record(s) written after the seal are not in this export."
        ));
        chinese.push_str(&format!("封存後寫入的 {later} 筆記錄不在此匯出中。"));
    }
    writeln!(out, "{english} / {chinese}").map_err(io_failure)?;
    Ok(ExitCode::Success)
}

fn verify_failed_bundle(out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    writeln!(
        out,
        "Bundle verification failed: the bundle was modified or is incomplete. / 執行包驗證失敗：執行包已被修改或不完整。"
    )
    .map_err(io_failure)?;
    Ok(ExitCode::RuntimeFailure)
}

fn run_verify(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(bundle_path) = flags.value("bundle") {
        return verify_bundle_file(flags, context, out, bundle_path);
    }
    let project = flags.project_required(context)?;
    let task = flags
        .value("task")
        .ok_or_else(|| usage("review ledger verify requires --bundle or --task / review ledger verify 需要 --bundle 或 --task"))?;
    let report = with_services(context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        let store = state.state.project_store(&project)?;
        wefton_review::review::run_ledger::verify_live(store, &project, task)
    });
    match report {
        Ok(report) => {
            if json_enabled(flags, context) {
                write_json(
                    out,
                    &JsonValue::Object(
                        [
                            ("ok".to_string(), JsonValue::Bool(true)),
                            (
                                "records".to_string(),
                                JsonValue::Number(JsonNumber::Unsigned(report.records)),
                            ),
                            ("tip".to_string(), JsonValue::String(report.tip)),
                            ("not_chained_at_write".to_string(), not_chained_at_write()),
                        ]
                        .into(),
                    ),
                )?;
                return Ok(ExitCode::Success);
            }
            writeln!(
                out,
                "Ledger verified: {} records, chain intact. {CHAIN_SCOPE_EN} / 帳本已驗證：{} 筆記錄，鏈結完整。{CHAIN_SCOPE_ZH}",
                report.records, report.records,
            )
            .map_err(io_failure)?;
            Ok(ExitCode::Success)
        }
        Err(error) => {
            let missing_anchor = matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason)) if reason == "ledger_anchor_missing"
            );
            if json_enabled(flags, context) {
                write_json(
                    out,
                    &JsonValue::Object(
                        [
                            ("ok".to_string(), JsonValue::Bool(false)),
                            (
                                "reason".to_string(),
                                error
                                    .details
                                    .get("reason")
                                    .cloned()
                                    .unwrap_or(JsonValue::Null),
                            ),
                            (
                                "unlinkedRow".to_string(),
                                error
                                    .details
                                    .get("unlinkedRow")
                                    .cloned()
                                    .unwrap_or(JsonValue::Null),
                            ),
                        ]
                        .into(),
                    ),
                )?;
                return Ok(ExitCode::RuntimeFailure);
            }
            if unlinked_row(&error).is_some() {
                let inspect = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "review", "ledger", "query",
                ])
                .flag("task", task)
                .flag("project", project);
                writeln!(
                    out,
                    "Run verification failed: a run record is not linked in the run's chain. Inspect: {inspect}; the chain needs manual repair. / 執行驗證失敗：某筆執行記錄未連結在此執行的鏈中。請檢查：{inspect}；鏈結需手動修復。"
                )
                .map_err(io_failure)?;
            } else if missing_anchor {
                writeln!(
                    out,
                    "Run verification failed: no export found; export the run first. / 執行驗證失敗：找不到匯出記錄；請先匯出。"
                )
                .map_err(io_failure)?;
            } else {
                writeln!(
                    out,
                    "Run verification failed: the run no longer matches its export. / 執行驗證失敗：執行內容與匯出時不符。"
                )
                .map_err(io_failure)?;
            }
            Ok(ExitCode::RuntimeFailure)
        }
    }
}

/// A bundle matches its anchor only when tip, count, project and task all
/// agree: a bundle for another run must never verify against this anchor.
fn bundle_matches_anchor(
    report: &Result<wefton_review::review::run_ledger::VerifyReport, WeftonError>,
    anchor: &Option<wefton_review::review::run_ledger::LedgerAnchor>,
    project: &str,
    task: &str,
) -> bool {
    match (report, anchor) {
        (Ok(report), Some(anchor)) => {
            report.tip == anchor.tip
                && report.records == anchor.count
                && report.project == project
                && report.task == task
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectCheck {
    /// The bundle matches the recorded seal.
    Match,
    /// The run has no recorded seal; the bundle chain alone was verified.
    NoSeal,
    /// The bundle chain is intact but the bundle is explicitly unsealed,
    /// so it cannot match the recorded seal.
    Unsealed,
    /// The bundle does not match the recorded seal.
    Modified,
}

/// Decide what a `--project` cross-check means. Only a sealed bundle that
/// disagrees with its seal reports tampering; an unsealed bundle, or a run
/// with no seal at all, is a true statement about provenance, not damage.
/// A bundle for another project or task never earns a provenance answer:
/// cross-run bundles report `Modified` even when the chain is intact, and a
/// sealed bundle against a run with no seal is a cross-run bundle too.
fn project_check(
    matches: bool,
    bundle_sealed: Option<bool>,
    anchored: bool,
    identity_matches: bool,
) -> ProjectCheck {
    if matches {
        ProjectCheck::Match
    } else if !identity_matches {
        ProjectCheck::Modified
    } else if !anchored {
        if bundle_sealed == Some(true) {
            ProjectCheck::Modified
        } else {
            ProjectCheck::NoSeal
        }
    } else if bundle_sealed == Some(false) {
        ProjectCheck::Unsealed
    } else {
        ProjectCheck::Modified
    }
}

fn verify_bundle_file(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
    bundle_path: &str,
) -> Result<ExitCode, WeftonError> {
    let data = std::fs::read_to_string(bundle_path).map_err(|_| {
        failure(
            ErrorCode::InvalidInput,
            "cannot read the bundle file / 無法讀取執行包檔案",
            "ledger_bundle_unreadable",
        )
    })?;
    let parsed: serde_json::Value = serde_json::from_str(&data).map_err(|_| {
        failure(
            ErrorCode::InvalidInput,
            "the bundle file is not valid JSON / 執行包檔案不是有效的 JSON",
            "ledger_bundle_json",
        )
    })?;
    let bundle_sealed = parsed.get("sealed").and_then(serde_json::Value::as_bool);
    let report = wefton_review::review::run_ledger::verify_bundle(&from_serde(parsed));
    if flags.value("project").is_some() || flags.value("task").is_some() {
        let project = flags.project_required(context)?;
        let task = flags
            .value("task")
            .ok_or_else(|| usage("review ledger verify with --project also needs --task / 搭配 --project 使用時也需要 --task"))?;
        let anchored = with_services(context, Some(&project), |set, _| {
            let (state, _) = inputs_of(set)?;
            let store = state.state.project_store(&project)?;
            // The seal is only as good as the chain that carries it.
            wefton_review::review::run_ledger::verify_chain(store, &project, task)?;
            wefton_review::review::run_ledger::latest_anchor(store, task)
        })?;
        let matches = bundle_matches_anchor(&report, &anchored, &project, task);
        // A broken bundle keeps the legacy mismatch verdict; only an
        // intact bundle earns the finer provenance answers.
        let check = match &report {
            Ok(report) => {
                let identity_matches = report.project == project && report.task == task;
                project_check(matches, bundle_sealed, anchored.is_some(), identity_matches)
            }
            Err(_) => ProjectCheck::Modified,
        };
        let json = json_enabled(flags, context);
        match check {
            ProjectCheck::Match if json => {
                write_json(
                    out,
                    &JsonValue::Object(
                        [
                            ("ok".to_string(), JsonValue::Bool(true)),
                            ("reason".to_string(), JsonValue::Null),
                            ("not_chained_at_write".to_string(), not_chained_at_write()),
                        ]
                        .into(),
                    ),
                )?;
                return Ok(ExitCode::Success);
            }
            ProjectCheck::Match => {}
            ProjectCheck::NoSeal => {
                let records = report.as_ref().map(|report| report.records).unwrap_or(0);
                if json {
                    write_json(
                        out,
                        &JsonValue::Object(
                            [
                                ("ok".to_string(), JsonValue::Bool(true)),
                                ("sealed".to_string(), JsonValue::Bool(false)),
                                ("not_chained_at_write".to_string(), not_chained_at_write()),
                            ]
                            .into(),
                        ),
                    )?;
                    return Ok(ExitCode::Success);
                }
                writeln!(
                    out,
                    "Ledger verified: {records} records, chain intact (no seal recorded for this run). {CHAIN_SCOPE_EN} / 帳本已驗證：{records} 筆記錄，鏈結完整（此執行尚無封存）。{CHAIN_SCOPE_ZH}"
                )
                .map_err(io_failure)?;
                return Ok(ExitCode::Success);
            }
            ProjectCheck::Unsealed => {
                let records = report.as_ref().map(|report| report.records).unwrap_or(0);
                if json {
                    write_json(
                        out,
                        &JsonValue::Object(
                            [
                                ("ok".to_string(), JsonValue::Bool(false)),
                                (
                                    "reason".to_string(),
                                    JsonValue::String("ledger_bundle_unsealed".to_string()),
                                ),
                                ("not_chained_at_write".to_string(), not_chained_at_write()),
                            ]
                            .into(),
                        ),
                    )?;
                    return Ok(ExitCode::RuntimeFailure);
                }
                writeln!(
                    out,
                    "Bundle verified: {records} records, chain intact, but the bundle is not sealed to the recorded seal. {CHAIN_SCOPE_EN} / 執行包已驗證：{records} 筆記錄，鏈結完整，但執行包未封存至已記錄的封存。{CHAIN_SCOPE_ZH}"
                )
                .map_err(io_failure)?;
                return Ok(ExitCode::RuntimeFailure);
            }
            ProjectCheck::Modified => {
                if json {
                    write_json(
                        out,
                        &JsonValue::Object(
                            [
                                ("ok".to_string(), JsonValue::Bool(false)),
                                (
                                    "reason".to_string(),
                                    JsonValue::String("ledger_anchor_mismatch".to_string()),
                                ),
                            ]
                            .into(),
                        ),
                    )?;
                    return Ok(ExitCode::RuntimeFailure);
                }
                return verify_failed_bundle(out);
            }
        }
    }
    match report {
        Ok(report) => {
            if json_enabled(flags, context) {
                write_json(
                    out,
                    &JsonValue::Object(
                        [
                            ("ok".to_string(), JsonValue::Bool(true)),
                            (
                                "records".to_string(),
                                JsonValue::Number(JsonNumber::Unsigned(report.records)),
                            ),
                            ("tip".to_string(), JsonValue::String(report.tip)),
                            ("not_chained_at_write".to_string(), not_chained_at_write()),
                        ]
                        .into(),
                    ),
                )?;
                return Ok(ExitCode::Success);
            }
            writeln!(
                out,
                "Ledger verified: {} records, chain intact. {CHAIN_SCOPE_EN} / 帳本已驗證：{} 筆記錄，鏈結完整。{CHAIN_SCOPE_ZH}",
                report.records, report.records,
            )
            .map_err(io_failure)?;
            Ok(ExitCode::Success)
        }
        Err(_) => {
            if json_enabled(flags, context) {
                write_json(
                    out,
                    &JsonValue::Object(
                        [
                            ("ok".to_string(), JsonValue::Bool(false)),
                            (
                                "reason".to_string(),
                                JsonValue::String("ledger_bundle_invalid".to_string()),
                            ),
                        ]
                        .into(),
                    ),
                )?;
                return Ok(ExitCode::RuntimeFailure);
            }
            verify_failed_bundle(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn close_refusal_message_names_the_inspection() {
        assert_eq!(
            close_refused_message("task_1", "project_1"),
            "Run verification failed before close: a run record is not linked in the run's chain; nothing was closed. Inspect: wefton review ledger query --task task_1 --project project_1; the chain needs manual repair. / 執行記錄驗證失敗：某筆執行記錄未連結在此執行的鏈中，關閉前已拒絕，未提交任何變更。請檢查：wefton review ledger query --task task_1 --project project_1；鏈結需手動修復。"
        );
    }

    #[test]
    fn anchor_cross_check_compares_project_and_task() {
        use wefton_review::review::run_ledger::{LedgerAnchor, VerifyReport};
        let report = VerifyReport {
            project: "proj-a".to_string(),
            task: "task-1".to_string(),
            records: 3,
            tip: "tip-1".to_string(),
        };
        let anchor = LedgerAnchor {
            id: "anchor-1".to_string(),
            task_id: "task-1".to_string(),
            tip: "tip-1".to_string(),
            count: 3,
            exported_at: std::time::UNIX_EPOCH,
            prev_tip: None,
            turns_not_recorded: 0,
            sealed_body_hashes: None,
        };
        assert!(bundle_matches_anchor(
            &Ok(report.clone()),
            &Some(anchor.clone()),
            "proj-a",
            "task-1"
        ));
        assert!(
            !bundle_matches_anchor(
                &Ok(report.clone()),
                &Some(anchor.clone()),
                "proj-b",
                "task-1"
            ),
            "a bundle for another project must not match this anchor"
        );
        assert!(
            !bundle_matches_anchor(&Ok(report), &Some(anchor), "proj-a", "task-2"),
            "a bundle for another task must not match this anchor"
        );
    }

    #[test]
    fn project_check_names_provenance_not_damage() {
        use ProjectCheck::{Match, Modified, NoSeal, Unsealed};
        assert_eq!(project_check(true, Some(true), true, true), Match);
        assert_eq!(project_check(true, Some(false), true, true), Match);
        assert_eq!(project_check(false, Some(false), false, true), NoSeal);
        assert_eq!(project_check(false, None, false, true), NoSeal);
        assert_eq!(project_check(false, Some(false), true, true), Unsealed);
        assert_eq!(project_check(false, Some(true), true, true), Modified);
        assert_eq!(project_check(false, None, true, true), Modified);
    }

    #[test]
    fn project_check_cross_run_bundle_is_modified_not_provenance() {
        use ProjectCheck::Modified;
        // A sealed bundle against a run with no seal is a cross-run bundle.
        assert_eq!(project_check(false, Some(true), false, true), Modified);
        // A bundle for another project or task never earns NoSeal.
        assert_eq!(project_check(false, Some(false), false, false), Modified);
        assert_eq!(project_check(false, None, false, false), Modified);
        assert_eq!(project_check(false, Some(true), false, false), Modified);
        // ... nor Unsealed.
        assert_eq!(project_check(false, Some(false), true, false), Modified);
        assert_eq!(project_check(false, None, true, false), Modified);
        assert_eq!(project_check(false, Some(true), true, false), Modified);
    }
}

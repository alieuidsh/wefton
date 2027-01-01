//! `settings show` and `settings set`.

#[path = "settings_catalog.rs"]
mod catalog;

use crate::n01_commands::shared::{Flags, failure, with_services};
use catalog::{PROJECT_SETTINGS, Setting};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

struct Row {
    meaning: &'static str,
    key: String,
    value: String,
    source: &'static str,
    allowed: &'static str,
    change: &'static str,
}

const LEADER: &str = "person or leader";
const READ_ONLY: &str = "read only";

fn usage() -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        "usage: wefton settings show [--project <id>] [--json] | wefton settings set <key> <value> [--project <id>] [--actor <actor>] / 用法：wefton settings show 或 wefton settings set <鍵> <值>",
        "usage_error",
    )
}

fn output(error: std::io::Error) -> WeftonError {
    failure(ErrorCode::IoError, &error.to_string(), "output_failed")
}

pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_feature_ports::commands::flags::{SETTINGS_SET, SETTINGS_SHOW};
    let declared = match args.get(1).map(String::as_str) {
        Some("show") => SETTINGS_SHOW,
        Some("set") => SETTINGS_SET,
        _ => return Err(usage()),
    };
    let flags = Flags::parse_declared(args.get(2..).unwrap_or_default(), declared)?;
    if args[1] == "set" {
        return set(&flags, context, out);
    }
    if !flags.words.is_empty() {
        return Err(usage());
    }
    let project = flags.project(context);
    let rows = rows(context, project.as_deref())?;
    if flags.has("json") {
        let settings: Vec<_> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "key": row.key,
                    "meaning": row.meaning,
                    "value": row.value,
                    "source": row.source,
                    "allowed": row.allowed,
                    "changedBy": row.change,
                })
            })
            .collect();
        let report = serde_json::json!({ "project": project, "settings": settings });
        writeln!(out, "{report}").map_err(output)?;
    } else {
        for row in &rows {
            writeln!(
                out,
                "{} = {}  [{}; {}; {}]  {}",
                row.key, row.value, row.source, row.allowed, row.change, row.meaning
            )
            .map_err(output)?;
        }
        if project.is_none() {
            writeln!(
                out,
                "Project settings: name a project with --project <id>. / 專案設定：請用 --project <id> 指定專案。"
            )
            .map_err(output)?;
        } else {
            writeln!(
                out,
                "Reset any project setting to its default with `wefton settings set <key> default --project <id>` (or `null`). / 將任一專案設定重設為預設值：`wefton settings set <key> default --project <id>`（或 `null`）。"
            )
            .map_err(output)?;
        }
    }
    Ok(ExitCode::Success)
}

/// The project's stored policy; an unknown project refuses.
fn policy(context: &GlobalContext, project: &str) -> Result<JsonValue, WeftonError> {
    with_services(context, None, |set, _| {
        let (state, _) = crate::n01_commands::imp::inputs_of(set)?;
        let record = state
            .state
            .store()
            .get("projects", project)?
            .ok_or_else(|| {
                failure(
                    ErrorCode::NotFound,
                    "project not found / 找不到專案",
                    "project_not_found",
                )
            })?;
        // A legacy migration that cannot run must not fail a read:
        // show the record as stored (legacy keys still read).
        let record = wefton_projects::project_store::migrate_review_mode(
            state.state.as_ref(),
            record.clone(),
        )
        .unwrap_or(record);
        Ok(record
            .fields
            .get("policy")
            .cloned()
            .unwrap_or(JsonValue::Null))
    })
}

fn display_policy(policy: &JsonValue) -> Result<serde_json::Value, WeftonError> {
    serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(policy)).map_err(|_| {
        failure(
            ErrorCode::IntegrityFailure,
            "stored project record is malformed",
            "project_malformed",
        )
    })
}

/// Where a project setting is stored inside the policy.
fn stored<'a>(policy: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if key == "review.mode" {
        return policy
            .get("review")
            .and_then(|review| review.get("mode"))
            .or_else(|| policy.get("limits")?.get("review")?.get("mode"));
    }
    let root = policy.get("limits")?;
    if key == "usage.fallback_turns_per_day" {
        let usage = root.get("usage")?;
        return usage
            .get("fallback_turns_per_day")
            .or_else(|| usage.get("fallbackTurnsPerDay"));
    }
    key.split('.').try_fold(root, |value, part| value.get(part))
}

fn shown(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn project_row(policy: &serde_json::Value, setting: &Setting) -> Row {
    let value = stored(policy, setting.key);
    let mut row = Row {
        meaning: setting.meaning,
        key: setting.key.to_owned(),
        value: value.map_or_else(|| setting.default.to_owned(), shown),
        source: if value.is_some() {
            "project"
        } else {
            "default"
        },
        allowed: setting.allowed,
        change: if wefton_projects::person_write::PERSON_ONLY_LIMIT_PATHS
            .iter()
            .any(|keys| keys.iter().copied().eq(setting.key.split('.')))
        {
            "person only"
        } else {
            LEADER
        },
    };
    if setting.key == "review.second_look_percent" && value.is_none() {
        let own = policy.pointer("/review/second_look_percent");
        if let Some(value) = own.or_else(|| policy.pointer("/mod/review/secondLookPercent")) {
            row.value = shown(value);
            row.source = if own.is_some() { "project" } else { "mod" };
        }
    }
    if value.is_none() && setting.key == "runner.maxConcurrent" {
        let (n, source) = crate::commands::runner::concurrency(&JsonValue::Null);
        (row.value, row.source) = (n.to_string(), source);
    }
    row
}

fn environment(key: &str, name: &'static str, unset: &str, secret: bool) -> Row {
    let value = std::env::var(name).ok().filter(|value| !value.is_empty());
    Row {
        meaning: name,
        key: key.to_owned(),
        source: if value.is_some() {
            "environment"
        } else {
            "default"
        },
        value: match (value, secret) {
            (Some(_), true) => "set".to_owned(),
            (Some(value), false) => value,
            (None, true) => "not set".to_owned(),
            (None, false) => unset.to_owned(),
        },
        allowed: "environment variable",
        change: READ_ONLY,
    }
}

/// Search by meaning is a setting of this data folder, not of a project.
const MEANING: &str = "search.meaning";

fn meaning_row(context: &GlobalContext) -> Result<Row, WeftonError> {
    let stored = wefton_library::parts::meaning_checked(&context.data_dir)?;
    Ok(Row {
        meaning: "Search the library by meaning",
        key: MEANING.to_owned(),
        value: if stored == Some(true) { "on" } else { "off" }.to_owned(),
        source: if stored.is_some() { "file" } else { "default" },
        allowed: "on|off",
        change: LEADER,
    })
}

fn set_meaning(
    value: &str,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let on = match value {
        "on" => true,
        "off" => false,
        _ => {
            return Err(failure(
                ErrorCode::InvalidInput,
                "search.meaning takes on or off / search.meaning 只接受 on 或 off",
                "usage_error",
            ));
        }
    };
    let before = meaning_row(context)?.value;
    wefton_library::parts::set_meaning(&context.data_dir, on)?;
    writeln!(
        out,
        "{MEANING}: {before} -> {value} / 設定 {MEANING}：{before} → {value}"
    )
    .map_err(output)?;
    if on {
        let size = wefton_library::parts::text_parts_megabytes();
        writeln!(
            out,
            "The next `wefton library index <id>` downloads what is missing (up to about {size} MB). / 下一次 `wefton library index <id>` 會下載缺少的元件（最多約 {size} MB）。"
        )
        .map_err(output)?;
    }
    Ok(ExitCode::Success)
}

fn rows(context: &GlobalContext, project: Option<&str>) -> Result<Vec<Row>, WeftonError> {
    let mut rows = vec![
        Row {
            meaning: "Folder containing wefton state",
            key: "data_dir".to_owned(),
            value: context.data_dir.display().to_string(),
            source: match context.data_source.as_str() {
                "pointer" | "working-folder" => "file",
                "flag" => "flag",
                "env" | "environment" => "environment",
                _ => "default",
            },
            allowed: "--data-dir, WEFTON_DATA_DIR, wefton setup",
            change: READ_ONLY,
        },
        environment("language", "WEFTON_LANG", "system locale", false),
        environment("skills_dir", "WEFTON_SKILLS_DIR", "per runtime", false),
        environment("gateway_key", "WEFTON_API_KEY", "not set", true),
        meaning_row(context)?,
    ];
    #[cfg(target_os = "linux")]
    {
        let setting_file =
            wefton_process::runner_unit::start_at_login_setting_path(&context.data_dir);
        let enabled = wefton_process::runner_unit::start_at_login_enabled(&context.data_dir);
        rows.push(Row {
            meaning: "Resume runners at login",
            key: "runner.start_at_login".to_owned(),
            value: if enabled { "true" } else { "false" }.to_owned(),
            source: if setting_file.is_file() {
                "file"
            } else {
                "default"
            },
            allowed: "true|false",
            change: LEADER,
        });
    }
    let Some(project) = project else {
        return Ok(rows);
    };
    let stored_policy = policy(context, project)?;
    let limits = match &stored_policy {
        JsonValue::Object(policy) => policy.get("limits").unwrap_or(&JsonValue::Null),
        _ => &JsonValue::Null,
    };
    let effective: std::collections::BTreeMap<_, _> = crate::runner_command::runtime_limits(limits)
        .into_iter()
        .map(|(runtime, limit)| (runtime, limit.turns))
        .collect();
    let policy = display_policy(&stored_policy)?;
    rows.extend(
        PROJECT_SETTINGS
            .iter()
            .map(|setting| project_row(&policy, setting)),
    );
    rows.push(Row {
        meaning: "Runtime concurrency caps from the person's own perRuntime setting",
        key: "runner.perRuntime.effective".into(),
        value: serde_json::json!(effective).to_string(),
        source: "project and runtime",
        allowed: "runner.perRuntime limits / runner.perRuntime 限制",
        change: READ_ONLY,
    });
    // Use the same names and precedence as required_checks::command and configured.
    let mut checks = serde_json::Map::new();
    for name in ["sandboxChecks", "sandbox_checks", "checks"] {
        if let Some(entries) = policy[name].as_object() {
            checks.extend(entries.clone());
        }
    }
    let checks = (!checks.is_empty()).then_some(serde_json::Value::Object(checks));
    for (key, meaning, value) in [
        (
            "checks",
            "Check definitions for this project",
            checks.as_ref(),
        ),
        (
            "requiredChecks",
            "Checks required before promotion",
            policy
                .get("requiredChecks")
                .or_else(|| policy.get("required_checks")),
        ),
        (
            "sandbox",
            "Isolation policy for this project",
            policy.get("sandbox"),
        ),
    ] {
        let value = value.filter(|value| !value.is_null());
        rows.push(Row {
            meaning,
            key: format!("project.{key}"),
            value: value.map_or_else(|| "not set".to_owned(), shown),
            source: if value.is_some() {
                "project"
            } else {
                "default"
            },
            allowed: "see wefton project",
            change: READ_ONLY,
        });
    }
    Ok(rows)
}

fn set(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let [key, value] = flags.words.as_slice() else {
        return Err(usage());
    };
    #[cfg(target_os = "linux")]
    if key == "runner.start_at_login" {
        let enabled = match value.as_str() {
            "true" => true,
            "false" => false,
            _ => {
                return Err(failure(
                    ErrorCode::InvalidInput,
                    "runner.start_at_login must be true or false / runner.start_at_login 必須是 true 或 false",
                    "invalid_setting_value",
                ));
            }
        };
        let actor = flags.actor(context)?;
        crate::red_list_command::authorize_leader(
            &context.data_dir,
            Some(actor),
            flags.project(context).as_deref(),
            context.data_source == "worker-cli",
        )?;
        let before = if wefton_process::runner_unit::start_at_login_enabled(&context.data_dir) {
            "true"
        } else {
            "false"
        };
        let exe = std::env::current_exe()
            .map_err(|e| failure(ErrorCode::IoError, &e.to_string(), "exe_unavailable"))?;
        if context.data_dir.join("wefton.db").exists() {
            let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
            wefton_storage::st_store::with_pinned_format_write(&pin, || {
                wefton_process::runner_unit::set_start_at_login(&exe, pin.path(), enabled)
            })?;
        } else {
            wefton_process::runner_unit::set_start_at_login(&exe, &context.data_dir, enabled)?;
        }
        let after = if enabled { "true" } else { "false" };
        writeln!(
            out,
            "runner.start_at_login: {before} -> {after} / 設定 runner.start_at_login：{before} → {after}"
        )
        .map_err(output)?;
        return Ok(ExitCode::Success);
    }
    if key == MEANING {
        // Switching the meaning index is a person-or-leader act
        // like every other setting here; the next index may download
        // the meaning model, which set_meaning says below.
        let actor = flags.actor(context)?;
        crate::red_list_command::authorize_leader(
            &context.data_dir,
            Some(actor),
            flags.project(context).as_deref(),
            context.data_source == "worker-cli",
        )?;
        return set_meaning(value, context, out);
    }
    let Some(setting) = catalog::find(key) else {
        return Err(failure(
            ErrorCode::InvalidInput,
            &format!(
                "{key} is not a setting that can be changed here; see wefton settings show / {key} 不是可在這裡變更的設定；請看 wefton settings show"
            ),
            "unknown_setting",
        ));
    };
    let actor = flags.actor(context)?;
    let project = flags.project_required(context)?;
    if setting.key == "usage.display_zone" && !matches!(value.as_str(), "default" | "null") {
        let zone = serde_json::from_str::<String>(value).unwrap_or_else(|_| value.clone());
        wefton_usage_rules::present::resolve_display_zone(None, Some(&zone), None)?;
    }
    let before = project_row(&display_policy(&policy(context, &project)?)?, setting).value;
    let stored_value = if value == "default" {
        "null"
    } else {
        value.as_str()
    };
    let argv = [
        "project",
        "limits",
        "set",
        &format!("{key}={stored_value}"),
        "--project",
        &project,
        "--actor",
        &actor,
    ]
    .map(str::to_owned);
    let mut report = Vec::new();
    crate::n01_commands::project_limits_command::limits(&argv, context, &mut report)?;
    let after = project_row(&display_policy(&policy(context, &project)?)?, setting).value;
    writeln!(
        out,
        "{key}: {before} -> {after} / 設定 {key}：{before} → {after}"
    )
    .map_err(output)?;
    let report: serde_json::Value = serde_json::from_slice(&report).unwrap_or_default();
    for warning in report["warnings"].as_array().into_iter().flatten() {
        writeln!(out, "{}", shown(warning)).map_err(output)?;
    }
    Ok(ExitCode::Success)
}

#[cfg(test)]
#[path = "settings_numclass_tests.rs"]
mod settings_numclass_tests;

#[cfg(test)]
fn launch_budget(
    limits: &JsonValue,
    key: &str,
) -> wefton_isolation_rules::space_budget::SpaceBudget {
    use wefton_isolation_rules::space_budget::{HostCaps, ResolveOpts, resolve_with};
    let role = if key.ends_with(".reviewer") {
        "reviewer"
    } else {
        "worker"
    };
    resolve_with(
        limits,
        None,
        role,
        &HostCaps {
            logical_cpus: 16,
            windows: false,
        },
        &ResolveOpts {
            is_check: key == "cpu.check",
            ..ResolveOpts::default()
        },
    )
    .expect("launch budget")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_options_are_not_advertised_as_settings() {
        for key in wefton_policy_rules::policy_limits::REMOVED_SETTINGS {
            assert!(catalog::find(key).is_none(), "{key}");
        }
        assert!(!PROJECT_SETTINGS.iter().any(|setting| matches!(
            setting.key,
            "review.automatic" | "review.unavailable_alert_threshold"
        )));
    }

    #[test]
    fn review_mode_reads_legacy_before_migration() {
        let policy = serde_json::json!({"limits": {"review": {"mode": "off"}}});
        assert_eq!(
            stored(&policy, "review.mode"),
            Some(&serde_json::json!("off"))
        );
    }

    #[test]
    fn every_listed_setting_passes_the_limits_check() {
        let mut sections = std::collections::BTreeSet::new();
        for setting in PROJECT_SETTINGS {
            sections.insert(setting.key.split('.').next().unwrap_or_default());
            if setting.key == "review.mode" {
                continue;
            }
            let value: serde_json::Value =
                serde_json::from_str(setting.sample).unwrap_or_else(|_| setting.sample.into());
            let nested = setting
                .key
                .rsplit('.')
                .fold(value, |inner, part| serde_json::json!({ part: inner }));
            let limits =
                wefton_storage::st_state_files::parse_json_text(&nested.to_string()).expect("json");
            let checked = wefton_policy_rules::policy_limits::validate_limits(&limits);
            assert!(checked.is_ok(), "{}: {checked:?}", setting.key);
        }
        assert_eq!(sections.len(), 22, "{sections:?}");
    }

    /// Every `settings show` default is the value that
    /// acts when the project sets nothing, taken from the constant or
    /// function that acts. "not set" appears only where nothing acts: a
    /// reader treats an omitted value as absent. A key missing below
    /// fails naming itself, so a new setting
    /// cannot slip in unaudited.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_setting_default_matches_what_acts() {
        for setting in PROJECT_SETTINGS {
            assert_eq!(
                project_row(&serde_json::Value::Null, setting).value,
                acting_default(setting.key),
                "default of {}",
                setting.key
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn empty_limits() -> JsonValue {
        JsonValue::Object(Default::default())
    }

    /// One staged retention default out of the effective map.
    #[cfg(target_os = "linux")]
    fn retention_default(key: &str) -> String {
        let effective = wefton_policy_rules::policy_limits::retention_limits_of(&empty_limits())
            .expect("effective retention");
        let JsonValue::Object(map) = effective else {
            panic!("effective retention is an object");
        };
        match &map[key] {
            JsonValue::Number(number) => number
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| panic!("{key} is a whole number")),
            JsonValue::Null => "null".to_owned(),
            other => panic!("{key}: {other:?}"),
        }
    }

    /// The disk guard thresholds pinned by behavior: each boundary pair
    /// below flips the level, so the acting value is exact.
    #[cfg(target_os = "linux")]
    fn disk_default(key: &str) -> String {
        use wefton_policy_rules::disk_guard::{DiskLevel, disk_level};
        let empty = empty_limits();
        let pin = |total: u64, below: u64, at: u64, low: DiskLevel, high: DiskLevel| {
            assert_eq!(disk_level(total, below, &empty), low, "{key} below");
            assert_eq!(disk_level(total, at, &empty), high, "{key} at");
        };
        match key {
            // Warn below 10% free (and below 20 GB); fine at 10%.
            "retention.disk_warn_percent" => {
                pin(1000, 99, 100, DiskLevel::Warn, DiskLevel::Ok);
                "10".to_owned()
            }
            // Warn below 20 GB free (with under 10% free); fine at 20 GB.
            "retention.disk_warn_gb" => {
                let gb = 1024 * 1024 * 1024;
                pin(1000 * gb, 19 * gb, 21 * gb, DiskLevel::Warn, DiskLevel::Ok);
                "20".to_owned()
            }
            // Floor below 3% free (and below 5 GB); a warning at 3%.
            "retention.disk_floor_percent" => {
                pin(1000, 29, 30, DiskLevel::Floor, DiskLevel::Warn);
                "3".to_owned()
            }
            // Floor below 5 GB free (with under 3% free); a warning at 5 GB.
            "retention.disk_floor_gb" => {
                let gb = 1024 * 1024 * 1024;
                pin(1000 * gb, 4 * gb, 6 * gb, DiskLevel::Floor, DiskLevel::Warn);
                "5".to_owned()
            }
            _ => panic!("no disk probe for {key}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[allow(clippy::too_many_lines)]
    fn acting_default(key: &str) -> String {
        match key {
            "optimize.mode" => crate::optimizer::default_mode_name().to_owned(),
            "cpu.worker" | "cpu.reviewer" | "cpu.check" => {
                let budget = launch_budget(&empty_limits(), key);
                assert_eq!(budget.cpu_source, "machine_default");
                assert_eq!(budget.cpu_scope_cap_bp, None);
                if key == "cpu.check" {
                    let one_core =
                        wefton_storage::st_state_files::parse_json_text(r#"{"cpu":{"worker":1}}"#)
                            .expect("worker CPU setting");
                    assert_eq!(launch_budget(&one_core, key).cpu_scope_cap_bp, Some(10_000));
                    "worker setting or automatic".to_owned()
                } else {
                    "automatic".to_owned()
                }
            }
            "cpu.total" => {
                let budget = launch_budget(&empty_limits(), key);
                assert_eq!(
                    budget.cpu_quota_bp,
                    wefton_isolation_rules::space_budget::cpu_quota_basis_points(
                        wefton_policy_rules::policy_limits::cpu_machine_pool_cores(16)
                    )
                );
                "automatic".to_owned()
            }
            "entries.worker" | "entries.reviewer" => launch_budget(&empty_limits(), key)
                .entries
                .amount
                .to_string(),
            // review.*: the effective review (mods) and the review readers.
            "review.mode" => wefton_mods::resolve::effective_review(&empty_limits()).mode,
            "review.second_look_percent" => {
                wefton_policy_rules::policy_limits::second_look_percent_of(&empty_limits())
                    .to_string()
            }
            // Unset is unanswered: the review waits for the answer
            // (StoredAnswer::of_diversity), so nothing is shown as set.
            "review.diversity" => {
                assert_eq!(
                    wefton_contracts::review_choice::StoredAnswer::of_diversity(None),
                    wefton_contracts::review_choice::StoredAnswer::Unanswered
                );
                "not set".to_owned()
            }
            "review.max_rework_rounds" => wefton_mods::resolve::effective_review(&empty_limits())
                .max_rework_rounds
                .to_string(),
            "review.blocks_after_first" => {
                wefton_mods::resolve::effective_review(&empty_limits()).blocks_after_first
            }
            "review.rerun_failed_once" => wefton_mods::resolve::effective_review(&empty_limits())
                .rerun_failed_once
                .to_string(),
            // The reviewer's disk budget when the project sets nothing.
            "review.copy_max_bytes" => {
                wefton_review::review_assign::review_copy_budget(&empty_limits()).to_string()
            }
            "review.start_retry_s" => {
                wefton_review::review_assign::start_retry_seconds(&empty_limits()).to_string()
            }
            "review.consumption_reminder_minutes" => {
                wefton_policy_rules::policy_limits::stall_zero_policy(&empty_limits())
                    .consumption_reminder_minutes
                    .to_string()
            }
            "heartbeat_s" => {
                wefton_sessions::turn_dispatch::heartbeat_interval_s(&empty_limits()).to_string()
            }
            "skills.link_top_k" => {
                wefton_policy_rules::policy_limits::skills_link_top_k_of(&empty_limits())
                    .to_string()
            }
            "tokensave.cost_scoring" => {
                assert_eq!(
                    wefton_policy_rules::policy_limits::dispatch_cost_rank(&empty_limits(), 1),
                    1
                );
                wefton_policy_rules::policy_limits::TOKENSAVE_COST_SCORING_DEFAULT.to_owned()
            }
            "tokensave.prefix_guard" => {
                wefton_policy_rules::policy_limits::TOKENSAVE_PREFIX_GUARD_DEFAULT.to_owned()
            }
            "tokensave.pruning" => {
                wefton_policy_rules::policy_limits::TOKENSAVE_PRUNING_DEFAULT.to_owned()
            }
            // prompt_profiles: no mapping acts when unset; worker is the
            // downstream fallback for unmapped names (role_prompts).
            "prompt_profiles" => "not set".to_owned(),
            "steer.enabled" => {
                wefton_policy_rules::policy_limits::steering_enabled(&empty_limits()).to_string()
            }
            "maintenance.interval_hours" => {
                wefton_maintenance::ops_schedule::DEFAULT_INTERVAL_HOURS.to_string()
            }
            "memory.worker" => {
                wefton_isolation_rules::space_budget::resolve(
                    &empty_limits(),
                    None,
                    "worker",
                    &wefton_isolation_rules::space_budget::HostCaps::linux(),
                )
                .expect("worker budget")
                .memory
                .value
            }
            "memory.reviewer" => {
                wefton_isolation_rules::space_budget::resolve(
                    &empty_limits(),
                    None,
                    "reviewer",
                    &wefton_isolation_rules::space_budget::HostCaps::linux(),
                )
                .expect("reviewer budget")
                .memory
                .value
            }
            "disk.worker" => wefton_policy_rules::policy_limits::DISK_DEFAULT_WORKER.to_owned(),
            "disk.reviewer" => wefton_policy_rules::policy_limits::DISK_DEFAULT_REVIEWER.to_owned(),
            "cargo_home.worker" => {
                wefton_isolation_rules::space_budget::resolve(
                    &empty_limits(),
                    None,
                    "worker",
                    &wefton_isolation_rules::space_budget::HostCaps::linux(),
                )
                .expect("worker cargo_home")
                .cargo_home
                .value
            }
            "cargo_home.reviewer" => {
                wefton_isolation_rules::space_budget::resolve(
                    &empty_limits(),
                    None,
                    "reviewer",
                    &wefton_isolation_rules::space_budget::HostCaps::linux(),
                )
                .expect("reviewer cargo_home")
                .cargo_home
                .value
            }
            "runtimes.auto_update" => {
                crate::app_entry::list_look::project_cli_updates_enabled(&empty_limits())
                    .to_string()
            }
            "runtimes.wefton_release_check" => {
                crate::app_entry::list_look::project_wefton_release_check_enabled(&empty_limits())
                    .to_string()
            }
            // budget.default: absent caps nothing (reserve substitutes
            // u64::MAX and enforces only when set).
            "budget.default" => "not set".to_owned(),
            // budget.runtimes: absent caps no runtime (falls through to
            // the default, which is also absent).
            "budget.runtimes" => "not set".to_owned(),
            // Absent budgets 20 calls; tokens stay uncapped (policy_budget
            // returns no token cap when unset).
            "task_budget" => format!(
                "{} calls, tokens uncapped",
                wefton_contracts::dispatch_directives::DEFAULT_TIER_BUDGET_MODEL_CALLS
            ),
            // Host defaults without the stricter dispatch ledger caps.
            "timeouts.firstEventMs" => wefton_contracts::turn_contract::default_turn_timeouts()
                .first_event_ms
                .to_string(),
            "timeouts.idleMs" => wefton_contracts::turn_contract::default_turn_timeouts()
                .idle_ms
                .to_string(),
            "timeouts.toolMaxMs" => wefton_contracts::turn_contract::default_turn_timeouts()
                .tool_ms
                .to_string(),
            "timeouts.totalMs" => wefton_contracts::turn_contract::default_turn_timeouts()
                .total_ms
                .to_string(),
            // session.max_turn_minutes: absent caps no turn (dispatch
            // applies no MaxTurnTime; the 45-minute wake deadline bounds
            // launch admission, not the turn).
            "session.max_turn_minutes" => "not set".to_owned(),
            // session.stall_minutes: absent stalls nothing (stall_ms None,
            // the stall gate never fires).
            "session.stall_minutes" => "not set".to_owned(),
            "runner.maxConcurrent" => crate::commands::runner::concurrency(&empty_limits())
                .0
                .to_string(),
            // runner.perRuntime: runtimes without an entry are uncapped
            // (no built-in vendor caps).
            "runner.perRuntime" => "not set".to_owned(),
            "runner.maxStartsPerRound" => {
                wefton_agents::runner_svc::wake::DEFAULT_MAX_STARTS_PER_ROUND.to_string()
            }
            "runner.stallMs" => wefton_agents::runner_svc::stall::stall_config_of(&empty_limits())
                .stall_ms
                .to_string(),
            "runner.stall_kill_minutes" => {
                wefton_agents::runner_svc::stall::stall_config_of(&empty_limits())
                    .stall_kill_minutes
                    .to_string()
            }
            "runner.stall_busy_kill_minutes" => {
                wefton_agents::runner_svc::stall::stall_config_of(&empty_limits())
                    .stall_busy_kill_minutes
                    .to_string()
            }
            "runner.stallKillGraceMs" => {
                wefton_agents::runner_svc::stall::stall_config_of(&empty_limits())
                    .stall_kill_grace_ms
                    .to_string()
            }
            "runner.alert_first_minutes" => {
                wefton_agents::runner_svc::timers::DEFAULT_FIRST_MINUTES.to_string()
            }
            "runner.alert_repeat_cap_minutes" => {
                wefton_agents::runner_svc::timers::DEFAULT_REPEAT_CAP_MINUTES.to_string()
            }
            "runner.idle_exit_minutes" => {
                (wefton_agents::runner_svc::idle_exit::resolve_idle_exit_config(&empty_limits())
                    .window_ms
                    / 60_000)
                    .to_string()
            }
            "runner.stay_resident" => {
                wefton_agents::runner_svc::idle_exit::resolve_idle_exit_config(&empty_limits())
                    .stay_resident
                    .to_string()
            }
            "runner.auto_start" => {
                crate::runner_ensure::auto_start_enabled(&empty_limits()).to_string()
            }
            "runner.memory_floor_mb" => "automatic".to_owned(),
            "runner.rate_limit_backoff_max_minutes" => {
                wefton_sessions::session_command::rate_limit_backoff_minutes(&empty_limits())
                    .to_string()
            }
            "runner.maxMessageFailures" => {
                crate::runner_command::message_failure_limit(&empty_limits()).to_string()
            }
            "retention.messages_days" => retention_default("messages_days"),
            "retention.tasks_days" => retention_default("tasks_days"),
            "retention.approvals_days" => retention_default("approvals_days"),
            "retention.worktree_days" => retention_default("worktree_days"),
            "retention.reports_days" => retention_default("reports_days"),
            "retention.reports_max_mb" => retention_default("reports_max_mb"),
            "retention.review_copies_retained_days" => {
                retention_default("review_copies_retained_days")
            }
            "retention.review_copies_retained_max_mb" => {
                retention_default("review_copies_retained_max_mb")
            }
            "retention.run_log_days" => retention_default("run_log_days"),
            "retention.temp_days" => retention_default("temp_days"),
            "retention.disk_warn_percent" => disk_default("retention.disk_warn_percent"),
            "retention.disk_warn_gb" => disk_default("retention.disk_warn_gb"),
            "retention.disk_floor_percent" => disk_default("retention.disk_floor_percent"),
            "retention.disk_floor_gb" => disk_default("retention.disk_floor_gb"),
            "retention.audit_segments_days" => retention_default("audit_segments_days"),
            "retention.audit_max_total_mb" => retention_default("audit_max_total_mb"),
            "retention.message_archive_hours" => retention_default("message_archive_hours"),
            "retention.build_cache_project_gb" => "automatic".to_owned(),
            "retention.build_cache_total_gb" => "automatic".to_owned(),
            "retention.build_cache_project_entries" => "100000".to_owned(),
            "library.model_turns_per_run" => {
                crate::app_entry::tier2_runtime::gate::DEFAULT_MODEL_TURNS_PER_RUN.to_string()
            }
            // retention.copy_build_folders: absent adds nothing to the
            // built-in list of folder names (ops_copy_keep).
            "retention.copy_build_folders" => "not set".to_owned(),
            "usage.check_minutes" => {
                wefton_usage_rules::pacing_settings::resolve_usage_settings(None)
                    .expect("usage defaults")
                    .check_minutes
                    .to_string()
            }
            "usage.block_on_exhausted" => {
                wefton_usage_rules::pacing_settings::resolve_usage_settings(None)
                    .expect("usage defaults")
                    .block_on_exhausted
                    .to_string()
            }
            // usage.fallback_turns_per_day: absent caps nothing (None acts
            // as no cap).
            "usage.fallback_turns_per_day" => "not set".to_owned(),
            "usage.extra_spend_cents" => wefton_usage_rules::pacing_settings::usage_defaults()
                .extra_spend_cents
                .unwrap_or(0)
                .to_string(),
            // usage.pacing: absent disables pacing (no reserves act).
            "usage.pacing" => "not set".to_owned(),
            // usage.display_zone: absent falls back to the host offset.
            "usage.display_zone" => "not set".to_owned(),
            other => panic!("no acting default audited for {other}"),
        }
    }
}

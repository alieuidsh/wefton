//! End-to-end tests for numeric settings:
//! 1. Walks EVERY key in `PROJECT_SETTINGS`, writes a non-default value through
//!    the REAL `settings set` / `project limits set` command, asserts every
//!    stored `JsonNumber` in SQLite is canonical, checks `settings show --json`,
//!    and invokes the REAL production reader for every numeric setting that has
//!    one so silent `Signed`/`Unsigned` mismatches cannot recur.
//! 2. Exercises boundary & non-whole-number inputs (`1.5`, `-1`, `0`, `-0`,
//!    `i64::MAX`, `u64::MAX`, `"3.0"`, `3.0`, `1e3`) through the real CLI
//!    commands to verify valid whole numbers take effect and invalid values are
//!    refused with a true sentence (never silently defaulted).

use super::catalog::PROJECT_SETTINGS;
use super::*;
use std::sync::Arc;
use wefton_foundation::core_error::JsonNumber;

fn assert_canonical_numbers(value: &JsonValue, path: &str) {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => {
            assert!(
                *n < 0,
                "non-negative number stored as JsonNumber::Signed({n}) at {path}"
            );
        }
        JsonValue::Number(JsonNumber::Unsigned(_) | JsonNumber::Float(_)) => {}
        JsonValue::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                assert_canonical_numbers(item, &format!("{path}[{idx}]"));
            }
        }
        JsonValue::Object(fields) => {
            for (key, item) in fields {
                assert_canonical_numbers(item, &format!("{path}.{key}"));
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::String(_) => {}
    }
}

fn setup_project() -> (tempfile::TempDir, GlobalContext, String) {
    use wefton_projects::project_store::{OpenProjectRequest, open_project};
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("data");
    std::fs::create_dir(&root).expect("create data dir");
    std::fs::write(
        root.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .expect("write sandbox.json");
    let mut context = GlobalContext {
        data_dir: root,
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let project = with_services(&context, None, |set, handles| {
        let (state, execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = wefton_projects::project_store::project_store(
            state.state.clone(),
            crate::n01_commands::imp::agents_of(handles)?,
            execution.clock.clone(),
            execution.status_exclusion.clone(),
            (handles.clone(), handles.clone()),
            (handles.clone(), execution.backend.clone()),
            (
                execution.process.clone(),
                (
                    Arc::new(crate::app_entry::n01_project::FsPathProbe {
                        filesystem: state.filesystem.clone(),
                    }),
                    execution.child_environment.clone(),
                    "linux".into(),
                    execution.git_run.clone(),
                ),
            ),
        );
        let id = open_project(
            &store,
            &OpenProjectRequest {
                checks_source: None,
                name: "numclass".into(),
                repo: None,
                policy: None,
                actor: "human:test".into(),
                now: std::time::SystemTime::now(),
                main_ref: None,
                verified_git_folder: None,
            },
        )?
        .id;
        Ok(id)
    })
    .expect("open project");
    context.project = Some(project.clone());
    (temp, context, project)
}

fn call_settings(
    context: &GlobalContext,
    args: &[&str],
) -> (Result<ExitCode, WeftonError>, String) {
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let mut output = Vec::new();
    let result = run(&argv, context, &mut output);
    (result, String::from_utf8(output).expect("utf8"))
}

fn call_limits(context: &GlobalContext, args: &[&str]) -> (Result<ExitCode, WeftonError>, String) {
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let mut output = Vec::new();
    let result = crate::n01_commands::project_limits_command::limits(&argv, context, &mut output);
    (result, String::from_utf8(output).expect("utf8"))
}

fn read_stored_policy(context: &GlobalContext, project: &str) -> (u64, JsonValue) {
    with_services(context, Some(project), |set, _| {
        let (state, _) = crate::n01_commands::imp::inputs_of(set)?;
        let record = state
            .state
            .store()
            .get("projects", project)?
            .expect("project exists");
        let policy = record
            .fields
            .get("policy")
            .cloned()
            .unwrap_or(JsonValue::Null);
        Ok((record.version, policy))
    })
    .expect("read policy")
}

fn stored_limits(policy: &JsonValue) -> JsonValue {
    match policy {
        JsonValue::Object(map) => map.get("limits").cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    }
}

// Each observation runs the same resolver that a launch, dispatch, runner,
// budget, or maintenance pass uses. Compare only the result for this key
// so a change in a sibling cannot stand in for the setting under test.
fn acting_setting(context: &GlobalContext, project: &str, policy: &JsonValue, key: &str) -> String {
    use wefton_agents::runner_svc::{idle_exit, stall, timers, wake};
    use wefton_isolation_rules::space_budget::{HostCaps, resolve};
    use wefton_policy_rules::policy_limits as reader;
    let limits = &stored_limits(policy);
    let debug = |value: &dyn std::fmt::Debug| format!("{value:?}");
    match key {
        "optimize.mode" => crate::optimizer::acting_mode_name(context, project).to_owned(),
        "cpu.worker" | "cpu.reviewer" | "cpu.check" => {
            debug(&launch_budget(limits, key).cpu_scope_cap_bp)
        }
        "cpu.total" => launch_budget(limits, key).cpu_quota_bp.to_string(),
        "entries.worker" | "entries.reviewer" => {
            launch_budget(limits, key).entries.amount.to_string()
        }
        "review.mode" => wefton_mods::effective_review(policy).mode,
        "review.second_look_percent" => wefton_mods::effective_review(policy)
            .second_look_percent
            .to_string(),
        "review.diversity" => debug(&wefton_feature_ports::launch_judge::diversity(Some(policy))),
        "review.max_rework_rounds" => wefton_mods::effective_review(policy)
            .max_rework_rounds
            .to_string(),
        "review.blocks_after_first" => wefton_mods::effective_review(policy).blocks_after_first,
        "review.rerun_failed_once" => wefton_mods::effective_review(policy)
            .rerun_failed_once
            .to_string(),
        "review.copy_max_bytes" => {
            wefton_review::review_assign::review_copy_budget(limits).to_string()
        }
        "review.start_retry_s" => {
            wefton_review::review_assign::start_retry_seconds(limits).to_string()
        }
        "review.consumption_reminder_minutes" => reader::stall_zero_policy(limits)
            .consumption_reminder_minutes
            .to_string(),
        "heartbeat_s" => wefton_sessions::turn_dispatch::heartbeat_interval_s(limits).to_string(),
        "skills.link_top_k" => reader::skills_link_top_k_of(limits).to_string(),
        "tokensave.cost_scoring" => reader::dispatch_cost_rank(limits, 1).to_string(),
        "tokensave.prefix_guard" => reader::prefix_guard_enabled(limits).to_string(),
        "tokensave.pruning" => reader::role_tool_pruning(limits).to_string(),
        "runtimes.auto_update" => {
            crate::app_entry::list_look::project_cli_updates_enabled(limits).to_string()
        }
        "runtimes.wefton_release_check" => {
            crate::app_entry::list_look::project_wefton_release_check_enabled(limits).to_string()
        }
        "prompt_profiles" => debug(&wefton_session_rules::role_prompts::profile(
            "worker", "a", "a", limits,
        )),
        "steer.enabled" => reader::steering_enabled(limits).to_string(),
        "maintenance.interval_hours" => with_services(context, Some(project), |_, handles| {
            wefton_maintenance::ops_schedule::interval_hours(handles.as_ref(), project)
        })
        .expect("maintenance schedule")
        .to_string(),
        "memory.worker" | "memory.reviewer" => {
            let role = key.strip_prefix("memory.").unwrap();
            resolve(limits, None, role, &HostCaps::linux())
                .expect("space budget")
                .memory
                .amount
                .to_string()
        }
        "disk.worker" | "disk.reviewer" => {
            let role = key.strip_prefix("disk.").unwrap();
            resolve(limits, None, role, &HostCaps::linux())
                .expect("space budget")
                .disk
                .amount
                .to_string()
        }
        "cargo_home.worker" | "cargo_home.reviewer" => {
            let role = key.strip_prefix("cargo_home.").unwrap();
            resolve(limits, None, role, &HostCaps::linux())
                .expect("space budget")
                .cargo_home
                .amount
                .to_string()
        }
        "budget.default" | "budget.runtimes" => {
            let budget = wefton_usage::budget::budget_limits(policy);
            let runtime = if key == "budget.default" {
                "openai.codex"
            } else {
                "claude.cli"
            };
            debug(&wefton_usage::budget::budget_config_for(&budget, runtime))
        }
        "task_budget" => debug(&wefton_messages::task_lifecycle::configured_task_budget(
            limits,
        )),
        "timeouts.firstEventMs" => reader::turn_timeouts_of(limits).first_event_ms.to_string(),
        "timeouts.idleMs" => reader::turn_timeouts_of(limits).idle_ms.to_string(),
        "timeouts.toolMaxMs" => reader::turn_timeouts_of(limits).tool_ms.to_string(),
        "timeouts.totalMs" => reader::turn_timeouts_of(limits).total_ms.to_string(),
        "session.max_turn_minutes" | "session.stall_minutes" => {
            let turn = reader::session_turn_limits_of(
                limits,
                wefton_policy_rules::rbac::AgentRole::Worker,
            );
            if key == "session.max_turn_minutes" {
                debug(&turn.max_turn_ms)
            } else {
                debug(&turn.stall_ms)
            }
        }
        "runner.maxConcurrent" => crate::commands::runner::concurrency(limits).0.to_string(),
        "runner.maxStartsPerRound" => crate::runner_command::runner_cap(
            limits,
            "maxStartsPerRound",
            wake::DEFAULT_MAX_STARTS_PER_ROUND,
        )
        .to_string(),
        "runner.perRuntime" => {
            debug(&crate::runner_command::runtime_limits(limits).get("claude.cli"))
        }
        "runner.stallMs" => stall::stall_config_of(limits).stall_ms.to_string(),
        "runner.stall_kill_minutes" => stall::stall_config_of(limits)
            .stall_kill_minutes
            .to_string(),
        "runner.stall_busy_kill_minutes" => stall::stall_config_of(limits)
            .stall_busy_kill_minutes
            .to_string(),
        "runner.stallKillGraceMs" => stall::stall_config_of(limits)
            .stall_kill_grace_ms
            .to_string(),
        "runner.alert_first_minutes" => crate::runner_command::timer_minutes(
            limits,
            "alert_first_minutes",
            timers::DEFAULT_FIRST_MINUTES,
        )
        .to_string(),
        "runner.alert_repeat_cap_minutes" => crate::runner_command::timer_minutes(
            limits,
            "alert_repeat_cap_minutes",
            timers::DEFAULT_REPEAT_CAP_MINUTES,
        )
        .to_string(),
        "runner.idle_exit_minutes" => idle_exit::resolve_idle_exit_config(limits)
            .window_ms
            .to_string(),
        "runner.stay_resident" => idle_exit::resolve_idle_exit_config(limits)
            .stay_resident
            .to_string(),
        "runner.auto_start" => crate::runner_ensure::auto_start_enabled(limits).to_string(),
        "runner.memory_floor_mb" => debug(&field(
            field(limits, "runner").unwrap_or(&JsonValue::Null),
            "memory_floor_mb",
        )),
        "runner.rate_limit_backoff_max_minutes" => {
            wefton_sessions::session_command::rate_limit_backoff_minutes(limits).to_string()
        }
        "runner.maxMessageFailures" => {
            crate::runner_command::message_failure_limit(limits).to_string()
        }
        "retention.messages_days"
        | "retention.tasks_days"
        | "retention.approvals_days"
        | "retention.worktree_days"
        | "retention.reports_days"
        | "retention.reports_max_mb"
        | "retention.review_copies_retained_days"
        | "retention.review_copies_retained_max_mb"
        | "retention.temp_days"
        | "retention.audit_segments_days"
        | "retention.audit_max_total_mb"
        | "retention.copy_build_folders" => {
            let effective = reader::retention_limits_of(limits).expect("effective prune limits");
            debug(&field(&effective, key.strip_prefix("retention.").unwrap()))
        }
        "retention.run_log_days" => {
            wefton_review::review::packet_retention::effective_run_log_days(limits).to_string()
        }
        "retention.message_archive_hours" => {
            wefton_storage::st_message_archive::archive_hours(limits).to_string()
        }
        "retention.build_cache_project_gb"
        | "retention.build_cache_total_gb"
        | "retention.build_cache_project_entries" => {
            let effective = reader::retention_limits_of(limits).expect("effective prune limits");
            debug(&reader::cargo_cache_settings(&effective))
        }
        "library.model_turns_per_run" => {
            let stored = field(
                field(limits, "library").unwrap_or(&JsonValue::Null),
                "model_turns_per_run",
            )
            .and_then(|v| match v {
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n)) => {
                    Some(*n)
                }
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n)) => {
                    u64::try_from(*n).ok()
                }
                _ => None,
            });
            stored
                .unwrap_or(crate::app_entry::tier2_runtime::gate::DEFAULT_MODEL_TURNS_PER_RUN)
                .to_string()
        }
        "retention.disk_warn_percent" => disk_action(limits, 8, 1000),
        "retention.disk_warn_gb" => disk_action(limits, 1000, 25_000),
        "retention.disk_floor_percent" => disk_action(limits, 40, 1000),
        "retention.disk_floor_gb" => disk_action(limits, 400, 4500),
        "usage.check_minutes"
        | "usage.block_on_exhausted"
        | "usage.fallback_turns_per_day"
        | "usage.extra_spend_cents"
        | "usage.pacing"
        | "usage.display_zone" => usage_action(limits, key),
        _ => panic!("{key} needs a test of its acting reader"),
    }
}

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

fn disk_action(limits: &JsonValue, total_gib: u64, free_milli_gib: u64) -> String {
    let retention = wefton_policy_rules::policy_limits::retention_limits_of(limits).unwrap();
    let level = wefton_policy_rules::disk_guard::disk_level(
        total_gib << 30,
        (free_milli_gib << 30) / 1000,
        &retention,
    );
    format!("{level:?}")
}

fn usage_action(limits: &JsonValue, key: &str) -> String {
    let usage = wefton_usage_rules::pacing_settings::resolve_usage_settings(field(limits, "usage"))
        .expect("usage limits");
    match key {
        "usage.check_minutes" => usage.check_minutes.to_string(),
        "usage.block_on_exhausted" => usage.block_on_exhausted.to_string(),
        "usage.fallback_turns_per_day" => format!("{:?}", usage.fallback_turns_per_day),
        "usage.extra_spend_cents" => usage.extra_spend_cents.unwrap_or(0).to_string(),
        "usage.pacing" => format!("{:?}", usage.pacing),
        "usage.display_zone" => {
            wefton_usage_rules::present::resolve_display_zone(
                None,
                usage.display_zone.as_deref(),
                None,
            )
            .expect("display zone")
            .name
        }
        _ => unreachable!("{key}"),
    }
}

/// Takes over 10 s: every setting of the catalogue is set through the command,
/// and each set writes and syncs the store.
#[test]
fn every_catalog_setting_writes_canonical_numbers_and_takes_effect_in_real_reader() {
    let (_temp, context, project) = setup_project();
    let (_, mut policy) = read_stored_policy(&context, &project);
    for setting in PROJECT_SETTINGS {
        let before = acting_setting(&context, &project, &policy, setting.key);
        let (result, _) = call_settings(
            &context,
            &[
                "settings",
                "set",
                setting.key,
                setting.sample,
                "--project",
                &project,
            ],
        );
        assert!(
            result.is_ok(),
            "settings set {} {}: {result:?}",
            setting.key,
            setting.sample
        );
        let (version, next) = read_stored_policy(&context, &project);
        assert!(version >= 1);
        assert_canonical_numbers(&next, setting.key);
        let after = acting_setting(&context, &project, &next, setting.key);
        assert_ne!(
            before, after,
            "{} did not change its acting value",
            setting.key
        );
        policy = next;
    }
    let (show_res, show_out) = call_settings(
        &context,
        &["settings", "show", "--project", &project, "--json"],
    );
    assert!(show_res.is_ok(), "{show_res:?}");
    let shown: serde_json::Value = serde_json::from_str(&show_out).expect("show json");
    let rows = shown["settings"].as_array().expect("settings array");
    // Every extra row needs an acting reader or an explicit reason for
    // being a read-only projection, including platform-specific rows.
    for row in rows {
        let key = row["key"].as_str().unwrap();
        assert!(!row["meaning"].as_str().unwrap().is_empty(), "{key}");
        if PROJECT_SETTINGS.iter().any(|setting| setting.key == key) {
            continue;
        }
        match key {
            // These rows display the resolved environment, runtime limits
            // or stored project policy. No separate setter is advertised.
            "data_dir"
            | "language"
            | "skills_dir"
            | "gateway_key"
            | "project.checks"
            | "project.requiredChecks"
            | "project.sandbox"
            | "runner.perRuntime.effective" => assert_eq!(row["changedBy"], READ_ONLY),
            MEANING => {
                let (result, _) = call_settings(&context, &["settings", "set", MEANING, "off"]);
                result.unwrap();
                assert_eq!(meaning_row(&context).unwrap().value, "off");
            }
            #[cfg(target_os = "linux")]
            "runner.start_at_login" => {
                // Read the same switch the resume unit checks. Don't install
                // or change the user's login unit from a catalog test.
                assert_eq!(
                    row["value"],
                    wefton_process::runner_unit::start_at_login_enabled(&context.data_dir)
                        .to_string()
                );
            }
            other => panic!("missing settings reader for {other}"),
        }
    }
    for setting in PROJECT_SETTINGS {
        let row = rows
            .iter()
            .find(|r| r["key"].as_str() == Some(setting.key))
            .unwrap_or_else(|| panic!("missing {} in settings show", setting.key));
        assert_eq!(row["source"].as_str(), Some("project"), "{}", setting.key);
        assert_eq!(row["meaning"], setting.meaning);
        assert!(!setting.meaning.is_empty());
    }
}

#[test]
fn non_setting_signed_only_readers_accept_canonical_numbers() {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::WeftonError;

    // 1. cli_output::refusal_detail_suffix reads errno (non-negative -> Unsigned) and rpc_code (negative -> Signed).
    let mut details = BTreeMap::new();
    details.insert("errno".into(), JsonValue::Number(JsonNumber::from_i64(13)));
    details.insert("reason".into(), JsonValue::String("json_rpc_error".into()));
    details.insert(
        "code".into(),
        JsonValue::Number(JsonNumber::from_i64(-32600)),
    );
    let err = WeftonError {
        code: ErrorCode::IoError,
        message: "boom".into(),
        details,
    };
    let suffix = wefton_cli::cli_output::refusal_detail_suffix(&err);
    assert!(suffix.contains("errno=13"), "missing errno in {suffix}");
    assert!(
        suffix.contains("rpc_code=-32600"),
        "missing rpc_code in {suffix}"
    );

    // 2. st_sqlite_engine::transient_busy_error and st_obligation_relay::SqliteFailure::from_error
    //    must recognize canonical Unsigned SQLite primary/extended codes (5 / 261).
    let mut sq_details = BTreeMap::new();
    sq_details.insert("reason".into(), JsonValue::String("lock_timeout".into()));
    sq_details.insert(
        "sqlite_primary_code".into(),
        JsonValue::Number(JsonNumber::from_i64(5)),
    );
    sq_details.insert(
        "sqlite_extended_code".into(),
        JsonValue::Number(JsonNumber::from_i64(261)),
    );
    sq_details.insert(
        "sqlite_description".into(),
        JsonValue::String("database is locked".into()),
    );
    let sq_err = WeftonError {
        code: ErrorCode::IoError,
        message: "busy".into(),
        details: sq_details,
    };
    assert!(
        wefton_storage::st_store::transient_busy_error(&sq_err),
        "canonical Unsigned(261) sqlite_extended_code must be recognized as transient busy"
    );
    let failure = wefton_storage::st_obligation_relay::SqliteFailure::from_error(&sq_err)
        .expect("SqliteFailure::from_error must accept canonical Unsigned codes");
    assert_eq!(failure.primary_code, 5);
    assert_eq!(failure.extended_code, 261);
}

fn value_at<'a>(root: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
    let mut cur = root;
    for part in path {
        match cur {
            JsonValue::Object(map) => cur = map.get(*part)?,
            _ => return None,
        }
    }
    Some(cur)
}

fn show_setting_row(context: &GlobalContext, project: &str, key: &str) -> serde_json::Value {
    let (show_res, show_out) = call_settings(
        context,
        &["settings", "show", "--project", project, "--json"],
    );
    assert!(show_res.is_ok(), "{show_res:?}");
    let shown: serde_json::Value = serde_json::from_str(&show_out).expect("show json");
    shown["settings"]
        .as_array()
        .expect("settings array")
        .iter()
        .find(|r| r["key"].as_str() == Some(key))
        .cloned()
        .unwrap_or_else(|| panic!("missing {key} in settings show"))
}

#[test]
fn whole_number_settings_accept_valid_and_refuse_invalid_with_true_sentence() {
    let (_temp, context, project) = setup_project();

    // Accepted whole-number spellings (`3.0`, `1e3`, `3`, `-0`) are stored in the
    // single canonical `Unsigned` form, displayed as integer digits, and honored
    // by the real production readers.
    for (raw, expected_u64, expected_text) in [
        ("3.0", 3u64, "3"),
        ("1e3", 1000u64, "1000"),
        ("3", 3u64, "3"),
        ("-0", 0u64, "0"),
    ] {
        let (res, _) = call_settings(&context, &["settings", "set", "heartbeat_s", raw]);
        assert!(res.is_ok(), "heartbeat_s={raw} must be accepted: {res:?}");
        let (_, policy) = read_stored_policy(&context, &project);
        let limits = stored_limits(&policy);
        let stored = value_at(&limits, &["heartbeat_s"]);
        assert!(
            matches!(stored, Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n == expected_u64),
            "heartbeat_s={raw} must store Unsigned({expected_u64}), got {stored:?}"
        );
        let row = show_setting_row(&context, &project, "heartbeat_s");
        assert_eq!(row["value"].as_str(), Some(expected_text), "raw={raw}");
        assert_eq!(
            wefton_sessions::turn_dispatch::heartbeat_interval_s(&limits),
            expected_u64,
            "heartbeat_s={raw} must take effect"
        );
    }

    for (raw, expected_u64) in [("3.0", 3u64), ("1e3", 1000u64)] {
        let (res, _) = call_settings(
            &context,
            &["settings", "set", "retention.run_log_days", raw],
        );
        assert!(
            res.is_ok(),
            "retention.run_log_days={raw} must be accepted: {res:?}"
        );
        let (_, policy) = read_stored_policy(&context, &project);
        let limits = stored_limits(&policy);
        let stored = value_at(&limits, &["retention", "run_log_days"]);
        assert!(
            matches!(stored, Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n == expected_u64),
            "retention.run_log_days={raw} must store Unsigned({expected_u64}), got {stored:?}"
        );
        assert_eq!(
            wefton_review::review::packet_retention::effective_run_log_days(&limits),
            expected_u64
        );
    }

    let (res, _) = call_settings(
        &context,
        &["settings", "set", "review.start_retry_s", "3.0"],
    );
    assert!(res.is_ok(), "{res:?}");
    let (_, policy) = read_stored_policy(&context, &project);
    let limits = stored_limits(&policy);
    assert!(matches!(
        value_at(&limits, &["review", "start_retry_s"]),
        Some(JsonValue::Number(JsonNumber::Unsigned(3)))
    ));
    assert_eq!(
        value_at(&limits, &["review", "start_retry_s"])
            .and_then(wefton_policy_rules::policy_limits::start_retry_value),
        Some(3)
    );

    let (res, _) = call_settings(
        &context,
        &["settings", "set", "runner.maxConcurrent", "3.0"],
    );
    assert!(res.is_ok(), "{res:?}");
    let (_, policy) = read_stored_policy(&context, &project);
    let limits = stored_limits(&policy);
    assert!(matches!(
        value_at(&limits, &["runner", "maxConcurrent"]),
        Some(JsonValue::Number(JsonNumber::Unsigned(3)))
    ));
    assert_eq!(
        crate::runner_command::runner_cap(&limits, "maxConcurrent", 99),
        3
    );

    let (res, _) = call_settings(&context, &["settings", "set", "usage.check_minutes", "1e2"]);
    assert!(res.is_ok(), "{res:?}");
    let (_, policy) = read_stored_policy(&context, &project);
    let limits = stored_limits(&policy);
    assert!(matches!(
        value_at(&limits, &["usage", "check_minutes"]),
        Some(JsonValue::Number(JsonNumber::Unsigned(100)))
    ));
    let usage_cfg =
        wefton_usage_rules::pacing_settings::resolve_usage_settings(value_at(&limits, &["usage"]))
            .expect("resolve_usage_settings");
    assert_eq!(usage_cfg.check_minutes, 100);

    // Seed known-good heartbeat_s=42 before running refusal matrix; invalid writes must never overwrite it.
    let (res, _) = call_limits(&context, &["project", "limits", "set", "heartbeat_s=42"]);
    assert!(res.is_ok(), "{res:?}");

    for bad in [
        "3.5",
        "1.5",
        "0.5",
        "-2.5",
        "-1",
        "-60",
        "\"3\"",
        "\"3.0\"",
        "3601",
        "9223372036854775807",  // i64::MAX
        "18446744073709551615", // u64::MAX
        "18446744073709551616",
        "abc",
    ] {
        let (res, _) = call_settings(&context, &["settings", "set", "heartbeat_s", bad]);
        let err = res.expect_err(&format!("heartbeat_s={bad} must be refused"));
        assert_eq!(err.code, ErrorCode::InvalidInput, "bad={bad}");
        assert!(
            err.message.contains("whole number") && err.message.contains("write 3, not 3.5"),
            "bad={bad} gave misleading message: {}",
            err.message
        );
        let (_, after) = read_stored_policy(&context, &project);
        assert_eq!(
            wefton_sessions::turn_dispatch::heartbeat_interval_s(&stored_limits(&after)),
            42,
            "heartbeat_s={bad} must leave stored 42 intact"
        );
    }

    // 0, -0, fractions, text, and out-of-range values refused for runner.maxConcurrent (range 1..=100).
    for bad in ["0", "-0", "3.5", "\"3\"", "101"] {
        let (res, _) = call_settings(&context, &["settings", "set", "runner.maxConcurrent", bad]);
        let err = res.expect_err(&format!("runner.maxConcurrent={bad} must be refused"));
        assert_eq!(err.code, ErrorCode::InvalidInput, "bad={bad}");
        assert!(
            err.message.contains("whole number") && err.message.contains("write 3, not 3.5"),
            "bad={bad}: {}",
            err.message
        );
    }

    // Same refusal check for retention.run_log_days.
    for bad in [
        "0",
        "-0",
        "3.5",
        "1.5",
        "-1",
        "\"3\"",
        "\"3.0\"",
        "3651",
        "9223372036854775807",
        "18446744073709551615",
    ] {
        let (res, _) = call_settings(
            &context,
            &["settings", "set", "retention.run_log_days", bad],
        );
        let err = res.expect_err(&format!("retention.run_log_days={bad} must be refused"));
        assert_eq!(err.code, ErrorCode::InvalidInput, "bad={bad}");
        assert!(
            err.message.contains("whole number") && err.message.contains("write 3, not 3.5"),
            "bad={bad}: {}",
            err.message
        );
    }
}

#[test]
fn old_project_store_with_float_whole_numbers_opens_shows_canonical_and_takes_effect() {
    let (_temp, context, project) = setup_project();

    // Locate the project store SQLite database and inject raw literal `3.0`
    // spellings in `policy.limits`, simulating an older persisted project row.
    let db_path = [
        context.data_dir.join("wefton.db"),
        context.data_dir.join("state").join("wefton.db"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .unwrap_or_else(|| panic!("wefton.db not found under {}", context.data_dir.display()));
    let conn = rusqlite::Connection::open(&db_path).expect("open wefton.db");
    let raw_body: String = conn
        .query_row(
            "SELECT body FROM records WHERE collection = 'projects' AND id = ?1",
            rusqlite::params![project],
            |row| row.get(0),
        )
        .expect("read project body");
    let mut doc: serde_json::Value = serde_json::from_str(&raw_body).expect("parse body json");
    let limits_json = serde_json::json!({
        "heartbeat_s": 3.0,
        "review": {
            "max_rework_rounds": 3.0,
            "start_retry_s": 3.0,
            "consumption_reminder_minutes": 3.0
        },
        "skills": { "link_top_k": 3.0 },
        "maintenance": { "interval_hours": 3.0 },
        "retention": {
            "run_log_days": 3.0,
            "message_archive_hours": 3.0
        },
        "runner": {
            "maxConcurrent": 3.0,
            "idle_exit_minutes": 3.0,
            "stall_kill_minutes": 3.0,
            "alert_first_minutes": 3.0,
            "perRuntime": { "claude.cli": 3.0 }
        },
        "usage": {
            "check_minutes": 3.0,
            "step_percent": 3.0
        }
    });
    if !doc["policy"].is_object() {
        doc["policy"] = serde_json::json!({});
    }
    doc["policy"]["limits"] = limits_json;
    let updated_body = serde_json::to_string(&doc).expect("serialize body");
    assert!(
        updated_body.contains("3.0"),
        "fixture must literally persist 3.0: {updated_body}"
    );
    let changed = conn
        .execute(
            "UPDATE records SET body = ?1 WHERE collection = 'projects' AND id = ?2",
            rusqlite::params![updated_body, project],
        )
        .expect("update project body");
    assert_eq!(changed, 1);
    drop(conn);

    // Confirm the raw SQLite read actually yields Float(3.0).
    let (_, raw_policy) = read_stored_policy(&context, &project);
    let raw_limits = stored_limits(&raw_policy);
    assert!(
        matches!(
            value_at(&raw_limits, &["heartbeat_s"]),
            Some(JsonValue::Number(JsonNumber::Float(f))) if *f == 3.0
        ),
        "expected Float(3.0) from raw store, got {:?}",
        value_at(&raw_limits, &["heartbeat_s"])
    );

    // `settings show --project <id> --json` opens cleanly and shows "3", not "3.0".
    for key in [
        "heartbeat_s",
        "retention.run_log_days",
        "review.max_rework_rounds",
        "runner.maxConcurrent",
        "maintenance.interval_hours",
        "usage.check_minutes",
    ] {
        let row = show_setting_row(&context, &project, key);
        assert_eq!(row["source"].as_str(), Some("project"), "{key}");
        assert_eq!(row["value"].as_str(), Some("3"), "{key}");
    }

    // `project limits show --project <id>` succeeds and renders canonical integer `3`.
    let (show_res, show_out) = call_limits(
        &context,
        &["project", "limits", "show", "--project", &project],
    );
    assert!(show_res.is_ok(), "{show_res:?}");
    assert!(
        show_out.contains("\"heartbeat_s\":3") && !show_out.contains("3.0"),
        "expected canonical integer in project limits show: {show_out}"
    );

    // Every real reader honors BOTH raw Float(3.0) and manually constructed positive Signed(3).
    let signed_limits = {
        let mut map = serde_json::json!({
            "heartbeat_s": 3,
            "review": {
                "max_rework_rounds": 3,
                "start_retry_s": 3,
                "consumption_reminder_minutes": 3
            },
            "skills": { "link_top_k": 3 },
            "maintenance": { "interval_hours": 3 },
            "retention": {
                "run_log_days": 3,
                "message_archive_hours": 3
            },
            "runner": {
                "maxConcurrent": 3,
                "idle_exit_minutes": 3,
                "stall_kill_minutes": 3,
                "alert_first_minutes": 3,
                "perRuntime": { "claude.cli": 3 }
            },
            "usage": {
                "check_minutes": 3,
                "step_percent": 3
            }
        });
        let _ = &mut map;
        fn to_signed(v: &serde_json::Value) -> JsonValue {
            match v {
                serde_json::Value::Number(n) => {
                    JsonValue::Number(JsonNumber::Signed(n.as_i64().unwrap()))
                }
                serde_json::Value::Object(m) => {
                    JsonValue::Object(m.iter().map(|(k, v)| (k.clone(), to_signed(v))).collect())
                }
                _ => JsonValue::Null,
            }
        }
        to_signed(&map)
    };
    let signed_policy = JsonValue::Object([("limits".to_owned(), signed_limits.clone())].into());

    for (label, policy, limits) in [
        ("float_3_0", &raw_policy, &raw_limits),
        ("signed_3", &signed_policy, &signed_limits),
    ] {
        assert_eq!(
            wefton_sessions::turn_dispatch::heartbeat_interval_s(limits),
            3,
            "{label} heartbeat_interval_s"
        );
        assert_eq!(
            value_at(limits, &["review", "start_retry_s"])
                .and_then(wefton_policy_rules::policy_limits::start_retry_value),
            Some(3),
            "{label} start_retry_value"
        );
        assert_eq!(
            wefton_policy_rules::policy_limits::skills_link_top_k_of(limits),
            3,
            "{label} skills_link_top_k_of"
        );
        let sz = wefton_policy_rules::policy_limits::stall_zero_policy(limits);
        assert_eq!(
            sz.consumption_reminder_minutes, 3,
            "{label} consumption_reminder_minutes"
        );
        assert_eq!(
            wefton_mods::effective_review(policy).max_rework_rounds,
            3,
            "{label} effective_review"
        );
        assert_eq!(
            crate::runner_command::runner_cap(limits, "maxConcurrent", 99),
            3,
            "{label} runner_cap"
        );
        assert_eq!(
            crate::runner_command::runtime_limits(limits)
                .get("claude.cli")
                .map(|r| r.turns),
            Some(3),
            "{label} runtime_limits"
        );
        assert_eq!(
            crate::runner_command::timer_minutes(limits, "alert_first_minutes", 99),
            3,
            "{label} timer_minutes"
        );
        assert_eq!(
            wefton_agents::runner_svc::stall::stall_config_of(limits).stall_kill_minutes,
            3,
            "{label} stall_config_of"
        );
        assert_eq!(
            wefton_agents::runner_svc::idle_exit::resolve_idle_exit_config(limits).window_ms,
            3 * 60_000,
            "{label} resolve_idle_exit_config"
        );
        assert_eq!(
            wefton_storage::st_message_archive::archive_hours(limits),
            3,
            "{label} archive_hours"
        );
        assert_eq!(
            wefton_review::review::packet_retention::effective_run_log_days(limits),
            3,
            "{label} effective_run_log_days"
        );
        let usage_cfg = wefton_usage_rules::pacing_settings::resolve_usage_settings(value_at(
            limits,
            &["usage"],
        ))
        .expect("resolve_usage_settings");
        assert_eq!(usage_cfg.check_minutes, 3, "{label} check_minutes");
        assert_eq!(usage_cfg.step_percent, 3, "{label} step_percent");
    }

    let maint_hours = with_services(&context, Some(&project), |_, handles| {
        wefton_maintenance::ops_schedule::interval_hours(handles.as_ref(), &project)
    })
    .expect("interval_hours");
    assert_eq!(maint_hours, 3);
}

#[test]
fn neg_zero_and_fallback_digests_never_diverge() {
    use wefton_foundation::core_error::canonical_body_digest;

    let parsed_neg_zero = wefton_storage::st_state_files::parse_json_text("-0").expect("parse -0");
    assert_eq!(
        canonical_body_digest(&parsed_neg_zero).expect("neg zero digest"),
        canonical_body_digest(&JsonValue::Number(JsonNumber::Signed(0))).expect("signed 0 digest")
    );
    assert_eq!(
        canonical_body_digest(&parsed_neg_zero).expect("neg zero digest"),
        canonical_body_digest(&JsonValue::Number(JsonNumber::Unsigned(0)))
            .expect("unsigned 0 digest")
    );

    let policy_with = |num: JsonNumber| {
        JsonValue::Object(
            [(
                "limits".to_owned(),
                JsonValue::Object(
                    [
                        ("heartbeat_s".to_owned(), JsonValue::Number(num)),
                        (
                            "retention".to_owned(),
                            JsonValue::Object(
                                [(
                                    "disk_floor_gb".to_owned(),
                                    JsonValue::Number(JsonNumber::Float(0.5)),
                                )]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                ),
            )]
            .into(),
        )
    };

    let d_zero_s =
        wefton_feature_ports::review::precheck_policy_digest(&policy_with(JsonNumber::Signed(0)));
    let d_zero_u =
        wefton_feature_ports::review::precheck_policy_digest(&policy_with(JsonNumber::Unsigned(0)));
    let d_zero_f =
        wefton_feature_ports::review::precheck_policy_digest(&policy_with(JsonNumber::Float(-0.0)));
    assert_eq!(d_zero_s, d_zero_u);
    assert_eq!(d_zero_s, d_zero_f);

    let d_three_s =
        wefton_feature_ports::review::precheck_policy_digest(&policy_with(JsonNumber::Signed(3)));
    let d_three_u =
        wefton_feature_ports::review::precheck_policy_digest(&policy_with(JsonNumber::Unsigned(3)));
    let d_three_f =
        wefton_feature_ports::review::precheck_policy_digest(&policy_with(JsonNumber::Float(3.0)));
    assert_eq!(d_three_s, d_three_u);
    assert_eq!(d_three_s, d_three_f);

    assert_eq!(
        wefton_review::check_plan::json_sha256(&policy_with(JsonNumber::Signed(0))),
        wefton_review::check_plan::json_sha256(&policy_with(JsonNumber::Float(-0.0)))
    );
    assert_eq!(
        wefton_review::check_plan::json_sha256(&policy_with(JsonNumber::Signed(3))),
        wefton_review::check_plan::json_sha256(&policy_with(JsonNumber::Float(3.0)))
    );
}

#[test]
fn quotaread_settings_show_sign_in_caps() {
    let (_temp, context, _project) = setup_project();
    let (result, _) = call_settings(
        &context,
        &[
            "settings",
            "set",
            "runner.perRuntime",
            r#"{"xai.grok":8,"github.copilot":4,"openai.codex":3}"#,
        ],
    );
    result.expect("save runner limits");
    let (result, out) = call_settings(&context, &["settings", "show", "--json"]);
    result.expect("show runner limits");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let rows = report["settings"].as_array().unwrap();
    let effective = rows
        .iter()
        .find(|row| row["key"] == "runner.perRuntime.effective")
        .expect("effective limits row");
    let value: serde_json::Value =
        serde_json::from_str(effective["value"].as_str().unwrap()).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"xai.grok":8,"github.copilot":4,"openai.codex":3})
    );
    assert!(
        effective["allowed"]
            .as_str()
            .unwrap()
            .contains("perRuntime")
    );
}

#[test]
fn husage_project_limits_refuses_bad_zones_without_changing_the_day() {
    let (_temp, context, project) = setup_project();
    let set = |value: &str| call_limits(&context, &["project", "limits", "set", value]).0;
    set("usage.display_zone=+08:00").unwrap();
    let before = read_stored_policy(&context, &project);
    for bad in [
        "usage.display_zone=Asia/Taipei",
        r#"usage={"display_zone":"-01:60"}"#,
    ] {
        assert!(set(bad).is_err(), "{bad}");
        assert_eq!(read_stored_policy(&context, &project), before);
    }
}

#[test]
fn husage_settings_restores_the_host_zone() {
    let (_temp, context, project) = setup_project();
    for value in ["-05:30", "default"] {
        call_settings(&context, &["settings", "set", "usage.display_zone", value])
            .0
            .unwrap();
    }
    let (_, policy) = read_stored_policy(&context, &project);
    assert!(stored(&display_policy(&policy).unwrap(), "usage.display_zone").is_none());
}

#[test]
fn husage_settings_shows_changes_and_removes_the_active_daily_count() {
    let (_temp, context, project) = setup_project();
    let set = |value: &str| call_limits(&context, &["project", "limits", "set", value]).0;
    set("usage.fallbackTurnsPerDay=6").unwrap();
    let key = "usage.fallback_turns_per_day";
    let row = show_setting_row(&context, &project, key);
    assert_eq!(row["value"], "6");
    assert_eq!(row["source"], "project");
    set("usage.fallback_turns_per_day=12").unwrap();
    set("usage.fallbackTurnsPerDay=7").unwrap();
    call_settings(&context, &["settings", "set", key, "default"])
        .0
        .unwrap();
    let (_, policy) = read_stored_policy(&context, &project);
    assert_eq!(usage_action(&stored_limits(&policy), key), "None");
    assert!(set(r#"usage={"fallbackTurnsPerDay":5,"fallback_turns_per_day":6}"#).is_err());
}

#[test]
fn husage_limits_and_admission_agree_on_the_daily_count_range() {
    let (_temp, context, project) = setup_project();
    let key = "usage.fallback_turns_per_day";
    let set = |value: &str| call_settings(&context, &["settings", "set", key, value]).0;
    for value in ["1500000", "9007199254740991"] {
        set(value).unwrap();
        let (_, policy) = read_stored_policy(&context, &project);
        assert_eq!(
            usage_action(&stored_limits(&policy), key),
            format!("Some({value})")
        );
    }
    assert!(set("9007199254740992").is_err());
}

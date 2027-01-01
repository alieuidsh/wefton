//! The settings `settings show` lists and `settings set` accepts: every key the
//! product reads from a project's policy. `project limits` stores and checks them.

/// One project setting. `sample` is a value the validator accepts.
pub(crate) struct Setting {
    pub meaning: &'static str,
    pub key: &'static str,
    pub default: &'static str,
    pub allowed: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    pub sample: &'static str,
}

macro_rules! settings {
    ($($key:literal, $default:literal, $allowed:expr, $sample:literal, $meaning:expr;)*) => {
        pub(crate) const PROJECT_SETTINGS: &[Setting] = &[$(Setting {
            meaning: $meaning,
            key: $key,
            default: $default,
            allowed: $allowed,
            sample: $sample,
        }),*];
    };
}

settings! {
    "optimize.mode", "auto", "auto|propose|off", "propose", crate::optimizer::MODE_NOTICE;
    "review.mode", "standard", "standard|t3-only|off", "off", "Which tasks require a review";
    "review.diversity", "not set", "prefer|require|auto|off|runtime|model", "auto", "How to choose an independent reviewer";
    "review.second_look_percent", "0", "0..100", "25", "Percentage of passing tasks sampled for one extra paid review";
    "review.max_rework_rounds", "3", "0..20", "5", "Maximum rework rounds after review";
    "review.blocks_after_first", "serious", "all|serious", "all", "Which findings block later rounds";
    "review.rerun_failed_once", "true", "true|false", "false", "Retry failed review checks once";
    "review.copy_max_bytes", "8589934592", "positive integer", "1000000", "Maximum size of the review copy in bytes";
    "review.start_retry_s", "60", "1..3600", "90", "Delay before retrying a review start";
    "review.consumption_reminder_minutes", "15", "1..15", "10", "Minutes before reminding the reviewer about an unread result";
    "heartbeat_s", "60", "0..3600", "15", "Seconds between turn heartbeats";
    "skills.link_top_k", "6", "1..8", "4", "Maximum skills suggested for a task";
    "tokensave.cost_scoring", "enabled", "enabled|disabled", "disabled", "Include cost when ranking dispatch candidates";
    "tokensave.prefix_guard", "enforce", "enforce|warn|off", "off", "Check the reusable prompt prefix";
    "tokensave.pruning", "role-scoped", "off|role-scoped", "off", "Limit tools according to the role";
    "prompt_profiles", "not set", "JSON object: name to worker|engineer|researcher|dispatcher", "{\"a\":\"researcher\"}", "Prompt profile for each role";
    "steer.enabled", "true", "true|false", "false", "Deliver messages into a running turn";
    "maintenance.interval_hours", "6", "0..720", "12", "Hours between automatic maintenance passes";
    "memory.worker", "6g", "256m..32g", "8g", "Worker memory limit";
    "memory.reviewer", "2g", "256m..32g", "4g", "Reviewer memory limit";
    "disk.worker", "8g", "1g..1024g", "16g", "Worker disk limit";
    "disk.reviewer", "8g", "1g..1024g", "16g", "Reviewer disk limit";
    "cargo_home.worker", "2g", "256m..32g", "4g", "Worker Cargo home allowance";
    "cargo_home.reviewer", "1g", "256m..32g", "512m", "Reviewer Cargo home allowance";
    "cpu.worker", "automatic", "0.5..64 cores in steps of 0.5", "0.5", "Worker CPU limit";
    "cpu.reviewer", "automatic", "0.5..64 cores in steps of 0.5", "0.5", "Reviewer CPU limit";
    "cpu.check", "worker setting or automatic", "0.5..64 cores in steps of 0.5", "1.5", "CPU limit for checks";
    "cpu.total", "automatic", "1..host thread count in steps of 0.5", "1", "Combined project CPU limit";
    "entries.worker", "2000000", "1000..100000000", "2500000", "Worker filesystem entry limit";
    "entries.reviewer", "2000000", "1000..100000000", "2500000", "Reviewer filesystem entry limit";
    "runtimes.auto_update", "true", "true|false", "false", "Update wefton-managed CLIs in the background for this project";
    "runtimes.wefton_release_check", "true", "true|false", "false", "Check for a new wefton release";
    "budget.default", "not set", "JSON object: max_turns, window_minutes, per_agent_max_turns", "{\"max_turns\":10,\"window_minutes\":60}", "Turn budget for runtimes without their own budget";
    "budget.runtimes", "not set", "JSON object: runtime to a budget", "{\"claude.cli\":{\"max_turns\":7,\"window_minutes\":30}}", "Turn budgets by runtime";
    "task_budget", "20 calls, tokens uncapped", "JSON object", "{\"max_model_calls\":12}", "Model calls and tokens allowed per task";
    "timeouts.firstEventMs", "120000", "1000..86400000 ms", "90000", "Maximum wait for the first turn event";
    "timeouts.idleMs", "600000", "1000..86400000 ms", "480000", "Maximum silence between turn events";
    "timeouts.toolMaxMs", "3600000", "1000..86400000 ms", "900000", "Maximum wait for a tool call";
    "timeouts.totalMs", "21600000", "1000..86400000 ms", "3600000", "Maximum duration of the whole turn";
    "session.max_turn_minutes", "not set", "JSON object: role to minutes or null", "{\"worker\":30}", "Additional turn duration cap in minutes by role";
    "session.stall_minutes", "not set", "positive integer or null", "10", "Minutes of inactivity before a session stalls";
    "runner.maxConcurrent", "machine", "1..100", "3", "Concurrent turns in this project";
    "runner.perRuntime", "not set", "JSON object: runtime to 1..100", "{\"claude.cli\":2}", "Concurrent turns allowed by runtime";
    "runner.maxStartsPerRound", "20", "1..100", "4", "New turns the runner may start per round";
    "runner.stallMs", "1800000", "1..86400000", "600000", "Milliseconds before the runner reports a stall";
    "runner.stall_kill_minutes", "60", "0..1440 (0: off, the busy limit too)", "30", "Minutes before stopping a stalled turn";
    "runner.stall_busy_kill_minutes", "360", "0..1440", "240", "Minutes before stopping a stalled busy turn";
    "runner.stallKillGraceMs", "10000", "1..10000", "1000", "Milliseconds allowed for a stalled turn to stop";
    "runner.alert_first_minutes", "15", "1..1440", "10", "Minutes before the first runner alert";
    "runner.alert_repeat_cap_minutes", "120", "1..1440", "60", "Maximum minutes between repeated runner alerts";
    "runner.idle_exit_minutes", "10", "1..1440", "30", "Minutes before an idle runner exits";
    "runner.stay_resident", "false", "true|false", "true", "Keep the runner alive while idle";
    "runner.auto_start", "true", "true|false", "false", "Start the runner when work is queued";
    "runner.memory_floor_mb", "automatic", "0..1048576 MB (0 off)", "1024", "Minimum free memory for new turns";
    "runner.rate_limit_backoff_max_minutes", "1440", "1..1440", "60", "Maximum retry delay after rate limiting";
    "runner.maxMessageFailures", "2", "1..20", "3", "Failed deliveries before holding a message";
    "retention.messages_days", "7", "1..36500", "9", "Days to retain messages";
    "retention.tasks_days", "14", "1..36500", "9", "Days to retain completed tasks";
    "retention.approvals_days", "14", "1..36500", "9", "Days to retain approvals";
    "retention.worktree_days", "14", "1..36500", "9", "Days to retain worktrees";
    "retention.reports_days", "90", "1..36500", "9", "Days to retain reports";
    "retention.reports_max_mb", "200", "1..36500", "900", "Report storage limit in MiB";
    "retention.review_copies_retained_days", "14", "1..36500", "9", "Days to retain review copies";
    "retention.review_copies_retained_max_mb", "2048", "1..36500", "900", "Review copy storage limit in MiB";
    "retention.run_log_days", "14", "1..3650", "30", "Days to retain run logs";
    "retention.temp_days", "7", "1..3650", "9", "Days to retain temporary files";
    "retention.disk_warn_percent", "10", "number above the floor, below 100", "15", "Warn below this free disk percentage";
    "retention.disk_warn_gb", "20", "number above the floor", "30", "Warn below this free disk space in GiB";
    "retention.disk_floor_percent", "3", "number above 0, below the warning", "2", "Stop new work below this free disk percentage";
    "retention.disk_floor_gb", "5", "number above 0, below the warning", "4", "Stop new work below this free disk space in GiB";
    "retention.audit_segments_days", "null", "null or 1..36500", "30", "Days to retain audit segments";
    "retention.copy_build_folders", "not set", "null or a JSON array of 1..32 folder names", "[\"_build\"]", "Build folders to copy with worktrees";
    "retention.audit_max_total_mb", "200", "1..36500", "300", "Audit storage limit in MiB";
    "retention.message_archive_hours", "24", "1..720", "48", "Hours before archiving messages";
    "retention.build_cache_project_gb", "automatic", "positive number in GiB", "16", "Build cache size per project in GiB";
    "retention.build_cache_total_gb", "automatic", "positive number in GiB", "40", "Combined build cache size in GiB";
    "retention.build_cache_project_entries", "100000", "1..9223372036854775807", "200000", "Build cache entry limit per project";
    "library.model_turns_per_run", "20", "0..1000", "10", "Model turns allowed per library run";
    "usage.check_minutes", "30", "0..1440", "15", "Minutes between usage checks";
    "usage.block_on_exhausted", "true", "true|false", "false", "Hold turns when the plan is exhausted";
    "usage.fallback_turns_per_day", "not set", "positive integer", "5", "Daily fallback turns when usage is unavailable";
    "usage.extra_spend_cents", "0", "0..4294967295 cents", "250", "Maximum extra plan spend in cents";
    "usage.pacing", "not set", "JSON object", "{\"enabled\":true}", "How to spread usage across the plan window";
    "usage.display_zone", "not set", "UTC or fixed offset ±HH:MM", "+08:00", "Time zone used to display usage";
}

pub(crate) fn find(key: &str) -> Option<&'static Setting> {
    PROJECT_SETTINGS.iter().find(|setting| setting.key == key)
}

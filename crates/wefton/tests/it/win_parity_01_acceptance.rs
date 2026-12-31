//! ACCEPTANCE:
//! Check the Windows allow-list against the command table on Linux and against
//! installed dispatch on Windows. The Linux dispatch must serve every pair.
//! Windows pairs that are unregistered or answer a platform refusal must have
//! exactly one matching line in `data/windows-parity-allow.txt`.
//!
//! Pair universe: `wefton::commands::table()` groups (minus Linux-never-served
//! groups, see EXCLUDED_GROUPS, checked against the installed registry on
//! Linux) crossed with `wefton_cli::compose::group_subcommands` (the
//! `BOUND_ROUTES` table), plus `backup` create/restore from BACKUP_ROUTES.
//! Two pairs are classified from `commands::table()` WindowsState instead of
//! dispatch because calling them could change the owner's machine even with a
//! temp data dir: `setup` (bare) and `runner start`. `login` is not probed at
//! all: its two platforms serve different forms, and a probe could start a vendor's
//! sign-in (excluded, like `sandbox`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use wefton::commands::WindowsState;
use wefton_cli::cli_output::ExitCode;
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};

/// Groups with platform-specific or effectful forms outside this probe.
const EXCLUDED_GROUPS: &[&str] = &["login", "sandbox", "uninstall", "update"];

/// Refusal reasons that mark a probed pair as missing on Windows.
const REFUSAL_REASONS: &[&str] = &[
    "linux_only",
    "desktop_unsupported_on_platform",
    "windows_turns_not_available",
    "windows_review_not_available",
    "windows_session_once_required",
    "windows_session_polling_unsupported",
    "windows_session_fresh_worktree_unsupported",
];

/// Reasons an allow-list line may carry: the refusal set above, plus the two
/// dispatch-level outcomes (`not_registered` = unknown command at dispatch,
/// `usage_error` = refused with a usage error for a subcommand Linux accepts).
const KNOWN_ALLOW_REASONS: &[&str] = &[
    "linux_only",
    "desktop_unsupported_on_platform",
    "windows_turns_not_available",
    "windows_review_not_available",
    "windows_session_once_required",
    "windows_session_polling_unsupported",
    "windows_session_fresh_worktree_unsupported",
    "not_registered",
    "usage_error",
];

/// Dispatching these pairs can admit runtimes or start processes.
const STATE_CLASSIFIED: &[(&str, &str)] = &[("setup", ""), ("runner", "start")];
const ALLOW_TEXT: &str = include_str!("data/windows-parity-allow.txt");

mod dispatch_record;

fn version_stub(
    _: &[String],
    _: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "version owner").expect("write");
    Ok(ExitCode::Success)
}

fn ok_owner(name: &'static str) -> OutputHandler {
    fn backup_owner(
        argv: &[String],
        _: &GlobalContext,
        out: &mut dyn std::io::Write,
    ) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
        writeln!(out, "backup owner called with {argv:?}").expect("write");
        Ok(ExitCode::Success)
    }
    fn task_owner(
        argv: &[String],
        _: &GlobalContext,
        out: &mut dyn std::io::Write,
    ) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
        writeln!(out, "task owner called with {argv:?}").expect("write");
        Ok(ExitCode::Success)
    }
    match name {
        "backup" => backup_owner as OutputHandler,
        _ => task_owner as OutputHandler,
    }
}

fn context_for(data_dir: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: data_dir.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    }
}

/// Every (group, subcommand) the installed Linux build serves, in sorted order.
/// `""` is the bare group invocation for groups whose BOUND_ROUTES entry is
/// `("", "")`. `usage` bare (`wefton usage`) is not served on Linux (it is a
/// usage error there too), so only its named subcommands are listed.
fn pairs() -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for entry in wefton::commands::table() {
        if EXCLUDED_GROUPS.contains(&entry.group) {
            continue;
        }
        let mut subs: Vec<String> = if entry.group == "backup" {
            // BACKUP_ROUTES in cli/src/compose.rs; `group_subcommands` only
            // reads BOUND_ROUTES, which has no `backup` entry.
            vec!["create".to_owned(), "restore".to_owned()]
        } else {
            wefton_cli::compose::group_subcommands(entry.group)
                .into_iter()
                .map(str::to_owned)
                .collect()
        };
        if entry.group == "usage" {
            subs.retain(|sub| !sub.is_empty());
        }
        if subs.is_empty() {
            // Bare-only groups (`doctor`, `maintenance`, `setup`, `status`,
            // `wait`): `group_subcommands` drops the `""` subcommand, so the
            // bare invocation is the pair.
            subs.push(String::new());
        }
        for sub in subs {
            pairs.push((entry.group.to_owned(), sub));
        }
    }
    pairs.sort();
    pairs.dedup();
    pairs
}

/// Fixed probe argv per pair. Flags are the minimum that gets the probe past
/// argument validation on Linux (so a usage error there means the probe is
/// wrong, and a usage error on Windows means the pair is missing); the data
/// dir never exists, so service-backed handlers fail fast without effects.
/// `missing_dir` is passed for argv that must name the data dir explicitly.
fn argv_for(group: &str, sub: &str, missing_dir: &Path) -> Vec<String> {
    let s = |word: &str| word.to_owned();
    let missing = missing_dir.to_string_lossy().into_owned();
    match (group, sub) {
        ("agent", "ask") => ["agent", "ask", "--run"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("agent", "list") => ["agent", "list", "--project", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("agent", "retire") => ["agent", "retire", "parity-agent", "--actor", "human:parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("agent", "set-model") => [
            "agent",
            "set-model",
            "parity-agent",
            "--model",
            "parity-model",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("agent", "resume") => [
            "agent",
            "resume",
            "parity-agent",
            "--actor",
            "human:parity",
            "--project",
            "parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("context", "set") => [
            "context",
            "set",
            "--context",
            "fresh",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("context", "show") => [
            "context",
            "show",
            "--actor",
            "human:parity",
            "--project",
            "parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("find", _) => vec![
            s("find"),
            s(sub),
            s("parity_probe"),
            s("--repo"),
            s("parity"),
            s("--worktree"),
            missing.clone(),
            s("--data-dir"),
            missing,
        ],
        ("index", "build") => vec![
            s("index"),
            s("build"),
            s("--repo"),
            s("parity"),
            s("--repo-root"),
            missing.clone(),
            s("--data-dir"),
            missing,
        ],
        ("index", "experiment") => vec![
            s("index"),
            s("experiment"),
            s("--task-set"),
            missing.clone(),
            s("--out-json"),
            missing.clone(),
            s("--out-table"),
            missing.clone(),
            s("--offline-smoke"),
            s("--data-dir"),
            missing,
        ],
        ("index", _) => vec![
            s("index"),
            s(sub),
            s("--repo"),
            s("parity"),
            s("--data-dir"),
            missing,
        ],
        ("leader", _) => [
            "leader",
            sub,
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        // `library index` re-execs the current binary for the indexing child;
        // passing the child's own flag reaches the handler without spawning.
        ("library", "index") => vec![
            s("library"),
            s("index"),
            s("--wefton-index-child"),
            s("--data-dir"),
            missing,
        ],
        ("maintenance", _) => [
            "maintenance",
            "--kind",
            "state",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("mcp-server", _) => {
            let rest: &[&str] = match sub {
                "propose" => &[
                    "--project",
                    "parity",
                    "--actor",
                    "human:parity",
                    "--name",
                    "parity",
                    "--purpose",
                    "parity",
                    "--transport",
                    "stdio",
                    "--command",
                    "true",
                ],
                "decide" => &["parity-id", "--approve", "--principal", "human:parity"],
                "revoke" => &["parity-id", "--principal", "human:parity"],
                "list" => &["--project", "parity"],
                _ => &["--project", "parity", "--actor", "human:parity"],
            };
            ["mcp-server", sub]
                .iter()
                .chain(rest)
                .map(|word| s(word))
                .collect()
        }
        ("message", "send") => [
            "message",
            "send",
            "parity-id",
            "hi",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("message", "resend") => [
            "message",
            "resend",
            "--id",
            "parity-id",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("message", "show") => [
            "message",
            sub,
            "parity-id",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("message", _) => ["message", sub, "parity-id", "--actor", "human:parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("project", "open") => ["project", "open", "--actor", "human:parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("project", "move") => vec![
            s("project"),
            s("move"),
            s("--project"),
            s("parity"),
            s("--repo"),
            missing,
            s("--actor"),
            s("human:parity"),
        ],
        ("project", "set-main-branch") => [
            "project",
            "set-main-branch",
            "main",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("project", "limits") => ["project", "limits", "show", "--project", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("project", "memory") => ["project", "memory", "list", "--project", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("project", "checks") => ["project", "checks", "show", "--project", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("red-list", "add") | ("red-list", "remove") => [
            "red-list",
            sub,
            "/tmp/wefton-parity-red-list-entry",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("red-list", "list") => ["red-list", "list"].iter().map(|word| s(word)).collect(),
        ("home", "open") | ("home", "close") => [
            "home",
            sub,
            "/wefton-parity-home-entry",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("home", "list") => ["home", "list", "--project", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("resource", _) => ["resource", "require", "windows-build", "--action", "build"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("result", _) => [
            "result",
            "ack",
            "--project",
            "parity",
            "--actor",
            "human:parity",
            "--result",
            "parity",
            "--disposition",
            "reviewed",
            "--reason",
            "parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("review", "record") => [
            "review",
            "record",
            "--task",
            "parity",
            "--project",
            "parity",
            "--actor",
            "human:parity",
            "--reviewer",
            "parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("review", "integrate") => [
            "review",
            "integrate",
            "--project",
            "proj_00000000000000000000000000000abc",
            "--actor",
            "human:parity",
            "--json",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("review", "ledger") => [
            "review",
            "ledger",
            "query",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("review", _) => [
            "review",
            sub,
            "--task",
            "parity",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("runner", "run") | ("runner", "stop") | ("runner", "status") | ("runner", "watchdog") => [
            "runner",
            sub,
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("runtime-hold", _) => [
            "runtime-hold",
            "clear",
            "--pool",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("session", "recover" | "holds" | "release") => ["session", sub, "--project", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("session", _) => [
            "session",
            "run",
            "--agent",
            "parity",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("optimize", _) => ["optimize", "status", "--project", "parity", "--json"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("scorecard", _) => [
            "scorecard",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("skill", _) => ["skill", "route", "--project", "parity", "--task", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("usage", _) => [
            "usage",
            sub,
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("settings", "set") => [
            "settings",
            "set",
            "review.mode",
            "off",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("promise", _) => {
            let mut argv = vec![s(group), s(sub)];
            match sub {
                "add" => argv.extend(["Parity probe", "--due", "+4h"].map(s)),
                "done" => argv.push(s("promise_00000000000000000000000000000000")),
                _ => {}
            }
            argv.extend(["--project", "parity", "--actor", "human:parity"].map(s));
            argv
        }
        ("inbox", _) => ["inbox", "--project", "parity", "--actor", "human:parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("wait", _) => [
            "wait",
            "--project",
            "parity",
            "--actor",
            "human:parity",
            "--for",
            "any",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("dispatch", "plan") => [
            "dispatch",
            "plan",
            "--project",
            "parity",
            "--actor",
            "human:parity",
            "--goal",
            "fix the helper",
            "--file",
            "src/lib.rs",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("dispatch", "record") => [
            "dispatch",
            "record",
            "--goal-id",
            "parity-goal",
            "--task-id",
            "task_parity",
            "--attempt-id",
            "attempt_parity",
            "--runtime",
            "google.agy",
            "--model",
            "gemini-4-carbon",
            "--tier",
            "T1",
            "--wall-seconds",
            "1",
            "--verdict",
            "PASS",
            "--json",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("dispatch", "check") => [
            "dispatch",
            "check",
            "--tier",
            "T1",
            "--elapsed-minutes",
            "1",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("dispatch", "launch") => [
            "dispatch",
            "launch",
            "--project",
            "parity",
            "--actor",
            "human:parity",
            "--plan",
            "plan-parity-missing",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("dispatch", "show") => ["dispatch", "show", "--plan", "plan-parity-missing"]
            .iter()
            .map(|word| s(word))
            .collect(),
        // `find`/`act` need positionals; without them the probe would record
        // a usage error instead of the handler's platform behaviour.
        ("desktop", "find") => ["desktop", "find", "parity-query"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("desktop", "act") => ["desktop", "act", "e1", "click"]
            .iter()
            .map(|word| s(word))
            .collect(),
        // The address is refused by the network policy, so the probe is
        // served (a policy refusal) without any network or browser work.
        ("web", "fetch") => ["web", "fetch", "https://127.0.0.1/"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("browser", "open") => ["browser", "open", "https://127.0.0.1/"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("browser", "find") => ["browser", "find", "parity"]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("browser" | "desktop", "batch") => vec![s(group), s("batch"), s("-")],
        ("browser", "act") => ["browser", "act", "e1", "click"]
            .iter()
            .map(|word| s(word))
            .collect(),
        // Enough to pass argument checks, so the probe reaches the handler.
        ("api-route", "set" | "check" | "remove") => [
            "api-route",
            sub,
            "--provider",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("api-route", "route-add" | "route-remove") => [
            "api-route",
            sub,
            "--route",
            "parity",
            "--provider",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("api-route", "route-order") => [
            "api-route",
            sub,
            "--route",
            "parity",
            "--provider",
            "parity",
            "--position",
            "1",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("api-route", "route-limits") => [
            "api-route",
            sub,
            "--route",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        ("api-route", "route-limits-ask") => [
            "api-route",
            sub,
            "--route",
            "parity",
            "--day-tokens",
            "1",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        // The checks name a missing folder id so the probe passes argument
        // validation and is served (a loader refusal), without any effect.
        ("mod", "check") => ["mod", "check", missing.as_str()]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("mod", "copy") => ["mod", "copy", "parity", missing.as_str()]
            .iter()
            .map(|word| s(word))
            .collect(),
        ("mod", "use") => [
            "mod",
            "use",
            "parity-mod",
            "--project",
            "parity",
            "--actor",
            "human:parity",
        ]
        .iter()
        .map(|word| s(word))
        .collect(),
        _ if sub.is_empty() => vec![s(group)],
        _ => vec![s(group), s(sub)],
    }
}

enum Probe {
    Served(String),
    Missing(String),
}

fn classify(argv: &[String], data_dir: &Path) -> Probe {
    let handlers = wefton::installed_command_handlers(ok_owner("backup"), ok_owner("task"));
    if argv.first().is_some_and(|g| g == "dispatch") && argv.get(1).is_some_and(|s| s == "record") {
        return dispatch_record::probe(&handlers);
    }
    let mut out = Vec::new();
    let mut err = Vec::new();
    match wefton_cli::compose::run_installed_command_with_handlers(
        argv,
        context_for(data_dir),
        version_stub as OutputHandler,
        &handlers,
        &mut out,
        &mut err,
    ) {
        Ok(exit) => {
            let err_text = String::from_utf8_lossy(&err);
            if exit == ExitCode::UsageError && err_text.contains("unknown command") {
                Probe::Missing("not_registered".into())
            } else if exit == ExitCode::UsageError {
                Probe::Missing("usage_error".into())
            } else {
                Probe::Served(format!("exit {exit:?}"))
            }
        }
        Err(failure) => {
            let reason = failure
                .cause
                .details
                .get("reason")
                .and_then(|value| match value {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| format!("{:?}", failure.cause.code));
            if REFUSAL_REASONS.contains(&reason.as_str()) {
                Probe::Missing(reason)
            } else {
                Probe::Served(format!("{:?} {reason}", failure.cause.code))
            }
        }
    }
}

struct AllowLine {
    group: String,
    sub: String,
    reason: String,
    row: String,
}

fn load_allow_text(text: &str) -> Result<Vec<AllowLine>, String> {
    let mut lines = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 4 {
            return Err(format!(
                "line {}: want 4 fields `<group> <subcommand|*> <reason> <row>`, got {parts:?}",
                index + 1
            ));
        }
        if !KNOWN_ALLOW_REASONS.contains(&parts[2]) {
            return Err(format!(
                "line {}: unknown reason {:?}, want one of {}",
                index + 1,
                parts[2],
                KNOWN_ALLOW_REASONS.join(", ")
            ));
        }
        lines.push(AllowLine {
            group: parts[0].into(),
            sub: parts[1].into(),
            reason: parts[2].into(),
            row: parts[3].into(),
        });
    }
    let mut seen = BTreeSet::new();
    for line in &lines {
        if !seen.insert(format!("{} {}", line.group, line.sub)) {
            return Err(format!(
                "duplicate allow-list entry for `{} {}`",
                line.group, line.sub
            ));
        }
    }
    Ok(lines)
}

fn pair_label(group: &str, sub: &str) -> String {
    if sub.is_empty() {
        group.to_owned()
    } else {
        format!("{group} {sub}")
    }
}

/// Windows registration and platform refusals for the fixed probe argv. Pending
/// groups with no Windows handler always fail at registry lookup. For mixed
/// groups, check the subcommand before using the group's default refusal.
fn windows_missing_from_table(pairs: &[(String, String)]) -> BTreeMap<String, String> {
    let entries = wefton::commands::table();
    pairs
        .iter()
        .filter_map(|(group, sub)| {
            let entry = entries
                .iter()
                .find(|entry| entry.group == group)
                .expect("command table entry");
            let route = pair_label(group, sub);
            let reason = match (entry.group, entry.windows_state) {
                // The binary supplies backup and task. Doctor's Windows handler
                // can only compile on Windows.
                ("backup" | "task" | "doctor", WindowsState::Native) => None,
                _ if entry.windows.is_none() => Some("not_registered"),
                ("review", _) => {
                    let argv = [group.clone(), sub.clone()];
                    (!wefton::win_check::is_windows_manual_review("windows", &argv))
                        .then_some("linux_only")
                }
                ("project", WindowsState::Pending(_))
                    if matches!(sub.as_str(), "memory" | "checks") =>
                {
                    None
                }
                ("project" | "runner" | "session", WindowsState::Pending(reason)) => {
                    let argv = [group.clone(), sub.clone()];
                    let target =
                        wefton::win_check::handler_target_for_argv("windows", group, &argv);
                    (target != wefton::win_check::HandlerTarget::WinStateRoute).then_some(reason)
                }
                (_, WindowsState::Pending(reason)) => Some(reason),
                (_, WindowsState::Native) => None,
                (_, WindowsState::NotOffered) => {
                    panic!("unoffered group in Linux pair universe: {group}")
                }
            }?;
            Some((route, reason.to_owned()))
        })
        .collect()
}

#[test]
fn windows_parity_allow_list_matches_command_table() {
    let pairs = pairs();
    let missing = windows_missing_from_table(&pairs);
    assert_allow_list("Windows command table", &pairs, &missing, ALLOW_TEXT);
}

#[test]
fn windows_parity_allow_list_is_exact() {
    // The Linux doctor probe scans HOME. Run the whole dispatch comparison in
    // a child so the other tests in this process keep their own environment.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEFTON_PARITY_CHILD").is_none() {
        let home = tempfile::tempdir().expect("parity home");
        let output = wefton_testkit::command_from(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "win_parity_01_acceptance::windows_parity_allow_list_is_exact",
                "--nocapture",
            ])
            .env("HOME", home.path())
            .env("WEFTON_PARITY_CHILD", "1")
            .output()
            .expect("run parity comparison");
        let stdout = String::from_utf8_lossy(&output.stdout);
        print!("{stdout}");
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "parity comparison failed: {}",
            output.status
        );
        return;
    }
    let started = std::time::Instant::now();
    let temp = tempfile::tempdir().expect("scratch temp dir");
    // Fresh data dir that never exists: service-backed probes fail fast here.
    let data_dir = temp.path().join("data-missing");
    assert!(
        !data_dir.exists(),
        "scratch data dir must not exist: {}",
        data_dir.display()
    );

    let pairs = pairs();
    assert!(
        pairs.len() >= 40,
        "pair universe unexpectedly small: {} pairs",
        pairs.len()
    );

    // Linux self-check: the universe is exactly the installed registry minus
    // the `version`/`batch` groups that are not part of the command table.
    if std::env::consts::OS == "linux" {
        let handlers = wefton::installed_command_handlers(ok_owner("backup"), ok_owner("task"));
        let registry = wefton_cli::compose::installed_command_registry(
            context_for(&data_dir),
            version_stub as OutputHandler,
            &handlers,
        )
        .expect("installed registry");
        let registered: BTreeSet<String> = registry
            .commands()
            .iter()
            .map(|spec| spec.group.clone())
            .collect();
        let mut expected: BTreeSet<String> = pairs.iter().map(|(group, _)| group.clone()).collect();
        expected.insert("version".into());
        expected.insert("batch".into());
        // Served on Linux but not probed (see EXCLUDED_GROUPS): it can remove files.
        expected.insert("uninstall".into());
        expected.insert("update".into());
        // Served on Linux but not probed (see EXCLUDED_GROUPS).
        expected.insert("login".into());
        assert_eq!(
            registered, expected,
            "installed Linux registry drifted from the pair universe"
        );
    }

    let (missing, served, slowest) = probe(&pairs, &data_dir);

    let elapsed = started.elapsed();
    println!(
        "win_parity_01: {} pairs probed ({} served) in {}ms on {}; slowest: {}",
        pairs.len(),
        served.len(),
        elapsed.as_millis(),
        std::env::consts::OS,
        slowest
            .iter()
            .map(|(ms, pair)| format!("{pair} {ms}ms"))
            .collect::<Vec<_>>()
            .join(", ")
    );

    if std::env::consts::OS == "linux" {
        assert!(
            missing.is_empty(),
            "Linux serves every pair, but {} probe(s) look missing:\n{}",
            missing.len(),
            missing
                .iter()
                .map(|(pair, reason)| format!("  {pair} -> {reason}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        return;
    }

    assert_allow_list("Windows installed dispatch", &pairs, &missing, ALLOW_TEXT);
}

fn assert_allow_list(
    source: &str,
    pairs: &[(String, String)],
    missing: &BTreeMap<String, String>,
    text: &str,
) {
    let allow = load_allow_text(text).expect("allow-list parses");
    let (unallowed, stale, bad_lines) = gate_findings(pairs, missing, &allow);
    assert!(
        bad_lines.is_empty() && unallowed.is_empty() && stale.is_empty(),
        "{source}: {} missing pair(s) without allow-list, {} stale allow entr(ies), {} bad line(s):\nmissing:\n{}\nstale:\n{}\nbad:\n{}",
        unallowed.len(),
        stale.len(),
        bad_lines.len(),
        unallowed
            .iter()
            .map(|pair| format!(
                "  {} -> {}",
                pair,
                missing.get(pair).expect("unallowed pair is missing")
            ))
            .collect::<Vec<_>>()
            .join("\n"),
        stale.join("\n  "),
        bad_lines.join("\n"),
    );
}

/// Refused pairs with their reason, served pairs with how they answered, and
/// the five slowest probes.
type Probed = (
    BTreeMap<String, String>,
    BTreeSet<String>,
    Vec<(u128, String)>,
);

/// Probes every pair through the installed dispatch on a data dir that does
/// not exist; returns the pairs this target refuses (with their reason), the
/// pairs it serves (with how they answered) and the five slowest probes.
fn probe(pairs: &[(String, String)], data_dir: &Path) -> Probed {
    let windows_missing = windows_missing_from_table(pairs);
    let mut missing: BTreeMap<String, String> = BTreeMap::new();
    let mut served: BTreeSet<String> = BTreeSet::new();
    let mut slowest: Vec<(u128, String)> = Vec::new();
    for (group, sub) in pairs {
        let probe_started = std::time::Instant::now();
        if STATE_CLASSIFIED.contains(&(group.as_str(), sub.as_str())) {
            let pair = pair_label(group, sub);
            if cfg!(windows)
                && let Some(reason) = windows_missing.get(&pair)
            {
                missing.insert(pair, reason.clone());
            } else {
                served.insert(pair);
            }
            continue;
        }
        let argv = argv_for(group, sub, data_dir);
        match classify(&argv, data_dir) {
            Probe::Served(detail) => {
                served.insert(format!("{} ({detail})", pair_label(group, sub)));
            }
            Probe::Missing(reason) => {
                missing.insert(pair_label(group, sub), reason);
            }
        }
        slowest.push((probe_started.elapsed().as_millis(), pair_label(group, sub)));
    }
    slowest.sort();
    slowest.reverse();
    slowest.truncate(5);
    (missing, served, slowest)
}

/// The gate's verdict for one allow-list: refused pairs with no line
/// (`unallowed`), lines for pairs this target serves (`stale`), and lines
/// that match no pair or carry the wrong refusal (`bad`).
fn gate_findings(
    pairs: &[(String, String)],
    missing: &BTreeMap<String, String>,
    allow: &[AllowLine],
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut allowed: BTreeMap<String, &AllowLine> = BTreeMap::new();
    let mut bad_lines = Vec::new();
    for line in allow {
        let mut hits = 0;
        for (group, sub) in pairs {
            if line.group == *group && (line.sub == "*" || line.sub == *sub) {
                let pair = pair_label(group, sub);
                if allowed.insert(pair.clone(), line).is_some() {
                    bad_lines.push(format!("{pair} matches more than one allow line"));
                }
                hits += 1;
            }
        }
        if hits == 0 {
            bad_lines.push(format!(
                "allow line matches no pair: `{} {} {} {}`",
                line.group, line.sub, line.reason, line.row
            ));
        }
    }
    for (pair, reason) in missing {
        if let Some(line) = allowed.get(pair)
            && *reason != line.reason
        {
            bad_lines.push(format!(
                "{pair} returned {reason}, expected {}",
                line.reason
            ));
        }
    }
    let missing_set: BTreeSet<String> = missing.keys().cloned().collect();
    let allowed_set: BTreeSet<String> = allowed.keys().cloned().collect();
    let unallowed: Vec<String> = missing_set.difference(&allowed_set).cloned().collect();
    let stale: Vec<String> = allowed_set.difference(&missing_set).cloned().collect();
    (unallowed, stale, bad_lines)
}

/// Re-adding a line for a pair that is served now fails the gate: each pair
/// this branch made work on Windows, listed again, shows up as stale.
#[test]
fn a_stale_allow_line_for_a_served_pair_fails_the_gate() {
    let pairs = pairs();
    let missing = if cfg!(windows) {
        let temp = tempfile::tempdir().expect("scratch temp dir");
        probe(&pairs, &temp.path().join("data-missing")).0
    } else {
        windows_missing_from_table(&pairs)
    };
    assert_allow_list("shipped allow-list", &pairs, &missing, ALLOW_TEXT);
    for (line, pair) in [
        ("message * not_registered re-added", "message withdraw"),
        ("wait * not_registered re-added", "wait"),
        (
            "resource require not_registered re-added",
            "resource require",
        ),
        ("result ack not_registered re-added", "result ack"),
        ("maintenance * linux_only re-added", "maintenance"),
        (
            "runtime-hold clear linux_only re-added",
            "runtime-hold clear",
        ),
    ] {
        let allow = load_allow_text(&format!("{ALLOW_TEXT}\n{line}\n")).expect("parses");
        let (_, stale, _) = gate_findings(&pairs, &missing, &allow);
        assert!(
            stale.iter().any(|seen| seen == pair),
            "`{line}` is caught as stale for `{pair}`: {stale:?}"
        );
    }
}

/// The pairs WIN-RUNNER-01a and WIN-AGENT-01 serve on Windows probe as served,
/// and keeping an allow-list line for any of them fails the gate as stale.
#[cfg(windows)]
#[test]
fn served_runner_and_agent_pairs_fail_the_gate_when_still_allowed() {
    let temp = tempfile::tempdir().expect("scratch temp dir");
    let data_dir = temp.path().join("data-missing");
    let served = [
        ("agent", "ask", "windows_turns_not_available"),
        ("agent", "retire", "linux_only"),
        ("agent", "resume", "linux_only"),
        ("agent", "set-model", "linux_only"),
        ("runner", "run", "windows_turns_not_available"),
        ("runner", "status", "linux_only"),
    ];
    let pairs: Vec<(String, String)> = served
        .iter()
        .map(|(group, sub, _)| (group.to_string(), sub.to_string()))
        .collect();
    let mut missing = BTreeMap::new();
    for (group, sub) in &pairs {
        if let Probe::Missing(reason) = classify(&argv_for(group, sub, &data_dir), &data_dir) {
            missing.insert(pair_label(group, sub), reason);
        }
    }
    assert!(missing.is_empty(), "still refused on Windows: {missing:?}");
    let text: String = served
        .iter()
        .map(|(group, sub, reason)| format!("{group} {sub} {reason} kept-line\n"))
        .collect();
    let allow = load_allow_text(&text).expect("allow-list parses");
    let (unallowed, stale, bad) = gate_findings(&pairs, &missing, &allow);
    assert!(
        unallowed.is_empty() && bad.is_empty(),
        "{unallowed:?} {bad:?}"
    );
    let expected: Vec<String> = pairs.iter().map(|(g, s)| pair_label(g, s)).collect();
    let mut expected = expected;
    expected.sort();
    assert_eq!(
        stale, expected,
        "every kept line must fail the gate as stale"
    );
    // The real list keeps none of them.
    let real = load_allow_text(ALLOW_TEXT).expect("allow-list parses");
    for (group, sub) in &pairs {
        assert!(
            !real
                .iter()
                .any(|line| line.group == *group && line.sub == *sub),
            "{group} {sub} is served but still allow-listed"
        );
    }
}

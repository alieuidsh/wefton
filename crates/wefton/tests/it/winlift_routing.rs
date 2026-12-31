use wefton::win_check::{
    ALL_GROUPS, HandlerTarget, LIFTED_GROUPS, STATE_GROUPS, USAGE_GROUP, agent_route,
    handler_target, handler_target_for_argv, project_route, review_route, runner_route,
    session_run_check, setup_check, status_check,
};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn context() -> GlobalContext {
    GlobalContext {
        data_dir: std::path::PathBuf::from("/nonexistent-w1-probe-dir"),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.to_string(),
    }
}

fn sorted(groups: &[&'static str]) -> Vec<&'static str> {
    let mut groups = groups.to_vec();
    groups.sort_unstable();
    groups
}

#[test]
fn gate_lifted_set_is_exactly_setup_probe_and_state_routes() {
    assert_eq!(*LIFTED_GROUPS, ["setup"]);
    assert_eq!(
        sorted(&STATE_GROUPS),
        sorted(&["status", "project", "agent"])
    );
    assert_eq!(
        sorted(&ALL_GROUPS),
        sorted(&[
            "agent",
            "context",
            "doctor",
            "guide",
            "inbox",
            "library",
            "login",
            "maintenance",
            "mcp",
            "mcp-server",
            "mod",
            "project",
            "promise",
            "review",
            "runner",
            "runtime-hold",
            "usage",
            "optimize",
            "scorecard",
            "session",
            "skill",
            "setup",
            "status"
        ])
    );
    for os in ["linux", "windows", "macos"] {
        for group in ALL_GROUPS.iter() {
            let expected = if os == "linux"
                || matches!(
                    *group,
                    "context" | "inbox" | "library" | "optimize" | "guide" | "mcp"
                )
                || (os == "windows"
                    && matches!(
                        *group,
                        "login" | "doctor" | "maintenance" | "promise" | "runtime-hold"
                    )) {
                HandlerTarget::Native
            } else if *group == "setup" {
                HandlerTarget::WinProbeCheck
            } else if STATE_GROUPS.contains(group) {
                HandlerTarget::WinStateRoute
            } else if *group == USAGE_GROUP || *group == "scorecard" {
                HandlerTarget::EffectFree
            } else {
                HandlerTarget::LinuxOnly
            };
            assert_eq!(handler_target(os, group), expected, "os={os} group={group}");
        }
    }
}

#[test]
fn gate_non_linux_handlers_match_routing() {
    if cfg!(target_os = "linux") {
        return;
    }
    for (group, handler) in wefton::n01_commands::handlers() {
        let argv = [group.to_string()];
        let mut out = Vec::new();
        match handler_target(std::env::consts::OS, group) {
            HandlerTarget::WinProbeCheck => {
                assert_eq!(group, "setup");
                let exit = handler(&argv, &context(), &mut out)
                    .unwrap_or_else(|error| panic!("{group} check failed: {}", error.message));
                let text = String::from_utf8(out).expect("check output is UTF-8");
                assert!(text.contains("windows-mxc"), "{group}: {text}");
                assert!(
                    exit == ExitCode::Success || exit == ExitCode::RuntimeFailure,
                    "{group}: {exit:?}"
                );
            }
            HandlerTarget::WinStateRoute => {
                assert!(STATE_GROUPS.contains(&group));
                if group == "status" {
                    let exit = handler(&argv, &context(), &mut out).unwrap();
                    assert_eq!(exit, ExitCode::Success, "{group}");
                    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
                    assert_eq!(value["data_dir_missing"], true, "{group}");
                    assert!(value["version"].is_object(), "{group}");
                    assert!(value.get("backend").is_none(), "{group}");
                } else {
                    let error = handler(&argv, &context(), &mut out)
                        .expect_err("bare state group must keep linux_only");
                    assert_eq!(
                        error.details.get("reason"),
                        Some(&JsonValue::String("linux_only".to_string())),
                        "{group}"
                    );
                    assert!(out.is_empty(), "{group}");
                }
            }
            HandlerTarget::LinuxOnly => {
                let error = match handler(&argv, &context(), &mut out) {
                    Ok(exit) => panic!("{group}: non-lifted group must keep linux_only ({exit:?})"),
                    Err(error) => error,
                };
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String("linux_only".to_string())),
                    "{group}"
                );
                assert!(out.is_empty(), "{group}");
            }
            HandlerTarget::EffectFree => {
                let error = handler(&argv, &context(), &mut out)
                    .expect_err("effect-free group must refuse bare group argv");
                assert_eq!(error.code, ErrorCode::InvalidInput, "{group}");
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String("usage_error".into())),
                    "{group}"
                );
                if group == "scorecard" {
                    // Bare `scorecard` is a valid shape; it refuses at the
                    // required project with the bilingual missing-input line.
                    assert!(
                        error.message.contains("missing input: project"),
                        "{group}: {}",
                        error.message
                    );
                    assert!(
                        error.message.contains("缺少輸入"),
                        "{group}: {}",
                        error.message
                    );
                } else {
                    // Bare `usage` is the usage report itself; with no actor in
                    // the context it refuses at the required actor, in the
                    // display language.
                    assert!(
                        error.message.contains("missing input: actor")
                            || error.message.contains("缺少輸入：actor"),
                        "{group}: {}",
                        error.message
                    );
                }
                assert!(out.is_empty(), "{group}");
            }
            HandlerTarget::Native => {
                if group == "optimize" {
                    let err = handler(&argv, &context(), &mut out).unwrap_err();
                    assert_eq!(err.code, ErrorCode::InvalidInput);
                    assert!(out.is_empty());
                    continue;
                }
                if group == "login" {
                    let error = handler(&argv, &context(), &mut out)
                        .expect_err("bare login requires an action");
                    assert_eq!(error.code, ErrorCode::InvalidInput);
                    assert_eq!(
                        error.details.get("reason"),
                        Some(&JsonValue::String("usage_error".into()))
                    );
                    assert!(error.message.contains("wefton login codex"));
                    assert!(error.message.contains("請使用"));
                    assert!(out.is_empty());
                    continue;
                }
                if group == "doctor" {
                    // The Windows doctor audits the access ledger of an existing folder never
                    // set up (`/x` has no drive on Windows): no entries, a clean audit.
                    let folder = tempfile::tempdir().unwrap();
                    let mut absolute = context();
                    absolute.data_dir = folder.path().to_path_buf();
                    let exit = handler(&argv, &absolute, &mut out)
                        .unwrap_or_else(|error| panic!("doctor failed: {}", error.message));
                    assert_eq!(exit, ExitCode::Success, "{}", String::from_utf8_lossy(&out));
                    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
                    assert_eq!(value["ok"], true);
                    assert_eq!(value["aclLedger"]["installed"], false);
                    continue;
                }
                if group == "sandbox" {
                    let error = handler(&argv, &context(), &mut out)
                        .expect_err("bare sandbox requires an action");
                    assert_eq!(
                        error.details.get("reason"),
                        Some(&JsonValue::String("usage_error".into()))
                    );
                    assert!(error.message.contains("wefton sandbox explain"));
                    assert!(error.message.contains("請使用"));
                    assert!(out.is_empty());
                    continue;
                }
                if group == "leader" {
                    let error = handler(&argv, &context(), &mut out)
                        .expect_err("bare leader requires an action");
                    assert_eq!(error.code, ErrorCode::InvalidInput);
                    assert_eq!(
                        error.details.get("reason"),
                        Some(&JsonValue::String("usage_error".into()))
                    );
                    let want = "leader requires status, acquire, renew, release or transfer";
                    assert!(error.message.contains(want));
                    assert!(out.is_empty());
                    continue;
                }
                if group == "wefton_find" || group == "wefton_library_status" {
                    // The library tools are `library find` and `library status`
                    // under their tool names: same result, same output.
                    let sub = if group == "wefton_find" {
                        "find"
                    } else {
                        "status"
                    };
                    let (_, library) = wefton::n01_commands::handlers()
                        .into_iter()
                        .find(|(name, _)| *name == "library")
                        .expect("library handler");
                    let tool = handler(&argv, &context(), &mut out);
                    let mut direct = Vec::new();
                    let command = library(
                        &["library".to_string(), sub.to_string()],
                        &context(),
                        &mut direct,
                    );
                    assert_eq!(format!("{tool:?}"), format!("{command:?}"), "{group}");
                    assert_eq!(out, direct, "{group}");
                    continue;
                }
                if group == "red-list" {
                    let error = handler(&argv, &context(), &mut out)
                        .expect_err("bare red-list requires an action");
                    assert_eq!(error.code, ErrorCode::InvalidInput);
                    assert_eq!(
                        error.details.get("reason"),
                        Some(&JsonValue::String("usage_error".into()))
                    );
                    assert!(error.message.contains("red-list needs an action"));
                    assert!(out.is_empty());
                    continue;
                }
                if group == "library" {
                    assert_eq!(
                        handler(&argv, &context(), &mut out).unwrap(),
                        ExitCode::RuntimeFailure
                    );
                    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
                    assert_eq!(value["error"]["code"], "InvalidArgument");
                    assert_eq!(
                        value["error"]["message"],
                        "unknown library command / 未知的知識庫命令"
                    );
                    assert_eq!(value["error"]["reason"], "library_command_unknown");
                    continue;
                }
                if matches!(group, "maintenance" | "runtime-hold") {
                    // Served natively by the handler Linux runs: a bare group is
                    // refused for its missing inputs, never as Linux-only.
                    let error = handler(&argv, &context(), &mut out)
                        .expect_err("a bare group lacks its required inputs");
                    assert_ne!(
                        error.details.get("reason"),
                        Some(&JsonValue::String("linux_only".into())),
                        "{group}"
                    );
                    assert!(out.is_empty(), "{group}");
                    continue;
                }
                if group == "doctor" {
                    #[cfg(windows)]
                    let mut doctor_ctx = context();
                    #[cfg(windows)]
                    {
                        doctor_ctx.data_dir =
                            std::path::PathBuf::from("C:\\nonexistent-w1-probe-dir");
                    }
                    #[cfg(not(windows))]
                    let doctor_ctx = context();
                    assert_eq!(
                        handler(&argv, &doctor_ctx, &mut out).unwrap(),
                        ExitCode::RuntimeFailure
                    );
                    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
                    assert_eq!(value["ok"], false);
                    assert_eq!(value["dataDir"]["reason"], "data_dir_not_usable", "{value}");
                    assert!(value["dns"]["outcome"].is_string(), "{value}");
                    assert!(value["dns"]["message_zh_tw"].is_string(), "{value}");
                    assert!(value["runtimes"].is_array(), "{value}");
                    for step in value["human_steps"].as_array().unwrap() {
                        let mut keys: Vec<&str> = step
                            .as_object()
                            .unwrap()
                            .keys()
                            .map(String::as_str)
                            .collect();
                        keys.sort_unstable();
                        assert_eq!(
                            keys,
                            ["cause", "code", "detail", "fix"],
                            "human_steps share one schema on every platform: {value}"
                        );
                    }
                    continue;
                }
                assert_eq!(group, "context");
                let argv = [
                    "context",
                    "show",
                    "--actor",
                    "human:route-test",
                    "--project",
                    "route-test",
                ]
                .map(str::to_string);
                let mut ctx = context();
                ctx.data_dir = std::path::PathBuf::new();
                assert_eq!(handler(&argv, &ctx, &mut out).unwrap(), ExitCode::Success);
                let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
                assert_eq!(value["actor"]["value"], "human:route-test");
                assert_eq!(value["actor"]["source"], "flag");
                assert_eq!(value["project"]["value"], "route-test");
                assert_eq!(value["project"]["source"], "flag");
            }

            HandlerTarget::WinTurnsRefused | HandlerTarget::WinReviewRefused => {
                panic!("group-only routing never lifts a refused run or review form")
            }
        }
    }
}

fn check_fn(
    name: &str,
) -> fn(&[String], &GlobalContext, &mut dyn std::io::Write) -> Result<ExitCode, WeftonError> {
    match name {
        "setup" => setup_check,
        "status" => status_check,
        "session" => session_run_check,
        "project" => project_route,
        "agent" => agent_route,
        "runner" => runner_route,
        "review" => review_route,
        _ => panic!("unknown lifted group {name}"),
    }
}

#[test]
fn winlift_refusals_follow_language() {
    if let Ok(language) = std::env::var("WINLIFT_LANGUAGE_CHILD") {
        let cases = [
            (
                "session",
                vec!["session", "run", "--once"],
                "session turns require an initialized Windows data directory",
                "執行工作階段回合需要已初始化的 Windows 資料目錄",
                "windows_turns_not_available",
            ),
            (
                "runner",
                vec!["runner", "run", "--once"],
                "runner turns are not available on this Windows build",
                "此 Windows 版本無法執行執行器回合",
                "windows_turns_not_available",
            ),
            (
                "agent",
                vec!["agent", "ask", "--run"],
                "agent turns are not available on this Windows build",
                "此 Windows 版本無法執行代理回合",
                "windows_turns_not_available",
            ),
            (
                "review",
                vec!["review", "assign"],
                "review commands are not available on this Windows build",
                "此 Windows 版本無法使用審查命令",
                "windows_review_not_available",
            ),
            (
                "review",
                vec!["review", "record"],
                "review commands are not available on this Windows build",
                "此 Windows 版本無法使用審查命令",
                "windows_review_not_available",
            ),
            (
                "review",
                vec!["review", "verify"],
                "review commands are not available on this Windows build",
                "此 Windows 版本無法使用審查命令",
                "windows_review_not_available",
            ),
        ];
        // On Windows x86_64 `runner run` and `agent ask --run` are served.
        let served = cfg!(all(windows, target_arch = "x86_64"));
        for (name, args, en, zh, reason) in cases {
            if served && matches!(name, "runner" | "agent") {
                continue;
            }
            let argv = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let mut out = Vec::new();
            let error = check_fn(name)(&argv, &context(), &mut out).unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(error.message, if language == "en" { en } else { zh });
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into()))
            );
            assert!(out.is_empty());
        }
        return;
    }
    for language in ["en", "zh-TW"] {
        let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "winlift_routing::winlift_refusals_follow_language",
                "--nocapture",
            ])
            .env("WINLIFT_LANGUAGE_CHILD", language)
            .env("WEFTON_LANG", language)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "language={language}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}

fn assert_probe_report(name: &str, argv: &[String]) {
    let mut out = Vec::new();
    let exit = check_fn(name)(argv, &context(), &mut out)
        .unwrap_or_else(|error| panic!("{name} check failed: {}", error.message));
    let text = String::from_utf8(out).expect("check output is UTF-8");
    // Redirected stdout uses the machine report with or without a flag.
    let report: serde_json::Value =
        serde_json::from_str(&text).expect("one redirected setup report");
    assert_eq!(report["backend"], "windows-mxc", "{name}: {text}");
    assert!(
        report.get("status").is_some() && report["fix_keys"].is_array(),
        "{name}: {text}"
    );
    let next = report["next"]["message"].as_str().expect("one command");
    assert!(
        next.starts_with("wefton setup") && !next.contains(['<', '>']),
        "{name}: {text}"
    );
    assert!(
        !std::path::Path::new("/nonexistent-w1-probe-dir").exists(),
        "{name}: a relative or fake data dir must never be created: {text}"
    );
    if cfg!(not(target_os = "windows")) {
        assert_eq!(exit, ExitCode::RuntimeFailure, "{name}");
    }
}

fn assert_full_status_missing_dir(argv: &[String]) {
    let mut out = Vec::new();
    let exit = status_check(argv, &context(), &mut out)
        .unwrap_or_else(|error| panic!("status check failed: {}", error.message));
    let text = String::from_utf8(out).expect("status output is UTF-8");
    assert_eq!(exit, ExitCode::Success, "status {argv:?}");
    if argv.iter().any(|arg| arg == "--human") {
        assert!(
            text.contains(
                "Data directory / 資料目錄: /nonexistent-w1-probe-dir (missing / 不存在)"
            ) && text.contains("Next step / 下一步: wefton setup"),
            "status {argv:?}: {text}"
        );
        return;
    }
    assert!(
        text.contains("\"data_dir_missing\":true"),
        "status {argv:?}: {text}"
    );
    assert!(text.contains("\"version\":"), "status {argv:?}: {text}");
    assert!(!text.contains("windows-mxc"), "status {argv:?}: {text}");
}

fn assert_linux_only(name: &str, argv: &[String]) {
    let mut out = Vec::new();
    let error = check_fn(name)(argv, &context(), &mut out)
        .expect_err("non-check form must keep linux_only");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("linux_only".to_string())),
        "{name} {argv:?}"
    );
    assert!(
        error
            .message
            .starts_with(&format!("This use of `wefton {name}")),
        "{name} {argv:?}: {}",
        error.message
    );
    assert!(
        error
            .message
            .contains("is available only on Linux in this release"),
        "{name} {argv:?}: {}",
        error.message
    );
    assert!(out.is_empty(), "{name} {argv:?}");
}

fn assert_turns_refused(name: &str, argv: &[String]) {
    let mut out = Vec::new();
    let error = check_fn(name)(argv, &context(), &mut out)
        .expect_err("run-only form must refuse turns without state effects");
    assert_eq!(error.code, ErrorCode::Unsupported, "{name} {argv:?}");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_turns_not_available".to_string()
        )),
        "{name} {argv:?}"
    );
    assert!(out.is_empty(), "{name} {argv:?}");
}

fn assert_review_refused(argv: &[String]) {
    let mut out = Vec::new();
    let error = review_route(argv, &context(), &mut out)
        .expect_err("review form must refuse without state effects");
    assert_eq!(error.code, ErrorCode::Unsupported, "{argv:?}");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_review_not_available".to_string()
        )),
        "{argv:?}"
    );
    assert!(out.is_empty(), "{argv:?}");
}

#[test]
fn lifted_checks_report_without_session_or_data_dir() {
    for argv in [
        vec!["setup".to_string()],
        vec!["setup".to_string(), "--json".to_string()],
        vec!["setup".to_string(), "--machine".to_string()],
        vec![
            "setup".to_string(),
            "--json".to_string(),
            "--machine".to_string(),
        ],
        vec![
            "setup".to_string(),
            "--data-dir=/x".to_string(),
            "--json".to_string(),
        ],
    ] {
        assert_probe_report("setup", &argv);
    }
    for argv in [
        vec!["status".to_string()],
        vec!["status".to_string(), "--json".to_string()],
        vec!["status".to_string(), "--human".to_string()],
        vec![
            "status".to_string(),
            "--data-dir".to_string(),
            "/x".to_string(),
        ],
        vec![
            "status".to_string(),
            "--data-dir=/x".to_string(),
            "--json".to_string(),
        ],
    ] {
        assert_full_status_missing_dir(&argv);
    }
}

#[test]
fn gate_table_lifts_probe_state_and_refused_forms() {
    let words = |items: &[&str]| items.iter().map(ToString::to_string).collect::<Vec<_>>();
    for (group, argv) in [
        ("session", words(&["session", "run"])),
        ("session", words(&["session"])),
        ("setup", words(&["setup", "--confirm"])),
        ("status", words(&["status", "--machine"])),
        ("agent", words(&["agent", "spawn"])),
        ("agent", words(&["agent", "ask", "--run"])),
        ("project", words(&["project", "open"])),
        ("runner", words(&["runner", "run"])),
        ("review", words(&["review", "assign"])),
    ] {
        assert_eq!(
            handler_target_for_argv("linux", group, &argv),
            HandlerTarget::Native,
            "os=linux group={group}"
        );
    }
    for os in ["win32", "windows", "macos"] {
        let argv = words(&["context", "show"]);
        assert_eq!(
            handler_target_for_argv(os, "context", &argv),
            HandlerTarget::Native
        );
    }
    let lifted = [
        ("setup", words(&["setup"]), HandlerTarget::WinProbeCheck),
        (
            "setup",
            words(&["setup", "--json"]),
            HandlerTarget::WinProbeCheck,
        ),
        (
            "setup",
            words(&["setup", "--machine"]),
            HandlerTarget::WinProbeCheck,
        ),
        (
            "setup",
            words(&["setup", "--data-dir=/x", "--json"]),
            HandlerTarget::WinProbeCheck,
        ),
        ("status", words(&["status"]), HandlerTarget::WinStateRoute),
        (
            "status",
            words(&["status", "--json"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "status",
            words(&["status", "--human"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "status",
            words(&["status", "--data-dir", "/x"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "project",
            words(&["project", "open"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "project",
            words(&["project", "open", "--repo", "/r"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "spawn"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "spawn", "--run"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "ask", "--task", "t"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "ask", "--task", "t", "--run"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "retire"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "set-model"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "agent",
            words(&["agent", "resume"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "session",
            words(&["session", "run"]),
            HandlerTarget::WinTurnsRefused,
        ),
        (
            "session",
            words(&["session", "run", "--project", "p"]),
            HandlerTarget::WinTurnsRefused,
        ),
        (
            "runner",
            words(&["runner", "run"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "runner",
            words(&["runner", "run", "--once"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "runner",
            words(&["runner", "status"]),
            HandlerTarget::WinStateRoute,
        ),
        (
            "review",
            words(&["review", "assign"]),
            HandlerTarget::WinReviewRefused,
        ),
        (
            "review",
            words(&["review", "record"]),
            HandlerTarget::WinReviewRefused,
        ),
        (
            "review",
            words(&["review", "verify"]),
            HandlerTarget::WinReviewRefused,
        ),
    ];
    for (group, argv, expected) in lifted {
        for os in ["windows", "macos", "win32"] {
            assert_eq!(
                handler_target_for_argv(os, group, &argv),
                if expected == HandlerTarget::WinReviewRefused && os != "macos" {
                    HandlerTarget::Native
                } else {
                    expected
                },
                "os={os} group={group} argv={argv:?}"
            );
        }
    }

    for argv in [
        words(&["usage"]),
        words(&["usage", "status", "--project", "p", "--actor", "human:a"]),
        words(&["usage", "report"]),
        words(&["usage", "bogus"]),
    ] {
        for os in ["windows", "macos"] {
            assert_eq!(
                handler_target_for_argv(os, "usage", &argv),
                HandlerTarget::EffectFree,
                "os={os} argv={argv:?}"
            );
        }
    }

    let refused = [
        ("session", words(&["session"])),
        ("session", words(&["session", "open"])),
        ("session", words(&["session", "runx"])),
        ("setup", words(&["setup", "run"])),
        ("setup", words(&["setup", "--confirm"])),
        ("status", words(&["status", "--machine"])),
        ("status", words(&["status", "foo"])),
        ("status", words(&["status", "--json", "--human"])),
        ("agent", words(&["agent"])),
        ("project", words(&["project"])),
        ("project", words(&["project", "limits"])),
        ("review", words(&["review"])),
        ("review", words(&["review", "other"])),
        ("runner", words(&["runner"])),
        ("runner", words(&["runner", "other"])),
        ("skill", words(&["skill", "route"])),
    ];
    for (group, argv) in refused {
        for os in ["windows", "macos"] {
            assert_eq!(
                handler_target_for_argv(os, group, &argv),
                HandlerTarget::LinuxOnly,
                "os={os} group={group} argv={argv:?}"
            );
        }
    }

    // Served on Windows by the handler Linux runs; still refused on other targets.
    for (group, argv) in [
        ("maintenance", words(&["maintenance"])),
        ("runtime-hold", words(&["runtime-hold", "clear"])),
    ] {
        assert_eq!(
            handler_target_for_argv("windows", group, &argv),
            HandlerTarget::Native,
            "group={group} argv={argv:?}"
        );
        assert_eq!(
            handler_target_for_argv("macos", group, &argv),
            HandlerTarget::LinuxOnly,
            "group={group} argv={argv:?}"
        );
    }
}

#[test]
fn session_run_refuses_turns_without_state_effects() {
    for argv in [
        vec!["session".to_string(), "run".to_string()],
        vec![
            "session".to_string(),
            "run".to_string(),
            "--once".to_string(),
        ],
        vec![
            "session".to_string(),
            "run".to_string(),
            "--project".to_string(),
            "p".to_string(),
        ],
    ] {
        assert_turns_refused("session", &argv);
    }
    let words = |items: &[&str]| items.iter().map(ToString::to_string).collect::<Vec<_>>();
    let runner_and_ask = [
        ("runner", words(&["runner", "run"])),
        ("runner", words(&["runner", "run", "--once"])),
        ("agent", words(&["agent", "ask", "--task", "t", "--run"])),
    ];
    for (name, argv) in &runner_and_ask {
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_served_without_state_effects(name, argv);
        } else {
            assert_turns_refused(name, argv);
        }
    }
}

/// A served Windows route refuses a call it cannot complete with its own
/// reason, never `windows_turns_not_available`, and creates no data folder.
fn assert_served_without_state_effects(name: &str, argv: &[String]) {
    let root = tempfile::tempdir().unwrap();
    let mut ctx = context();
    ctx.data_dir = root.path().join("missing");
    let mut out = Vec::new();
    let error = check_fn(name)(argv, &ctx, &mut out).expect_err("no data folder, no project");
    assert_ne!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_turns_not_available".to_string()
        )),
        "{name} {argv:?}"
    );
    assert!(out.is_empty(), "{name} {argv:?}");
    assert!(
        !ctx.data_dir.exists(),
        "{name} {argv:?} created the data folder"
    );
}

#[test]
fn review_forms_refuse_without_state_effects() {
    for form in ["assign", "record", "verify"] {
        assert_review_refused(&["review".to_string(), form.to_string()]);
    }
}

#[test]
fn spawn_run_keeps_explicit_unknown_flag_refusal() {
    let root = tempfile::tempdir().unwrap();
    let mut ctx = context();
    ctx.data_dir = root.path().to_path_buf();
    let mut out = Vec::new();
    let error = agent_route(
        &[
            "agent".to_string(),
            "spawn".to_string(),
            "--run".to_string(),
        ],
        &ctx,
        &mut out,
    )
    .expect_err("spawn --run must stay explicitly refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("unknown flag: --run"),
        "{}",
        error.message
    );
    assert!(out.is_empty());
    assert_eq!(
        std::fs::read_dir(root.path()).unwrap().count(),
        0,
        "refused spawn must not initialize services or state"
    );
}

#[test]
fn non_run_session_forms_keep_linux_only() {
    for argv in [
        vec!["session".to_string()],
        vec!["session".to_string(), "open".to_string()],
        vec!["session".to_string(), "runx".to_string()],
    ] {
        let mut out = Vec::new();
        let error = session_run_check(&argv, &context(), &mut out)
            .expect_err("non-run session form must keep linux_only");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("linux_only".to_string())),
            "{argv:?}"
        );
        assert!(out.is_empty(), "{argv:?}");
    }
}

#[test]
fn non_check_setup_status_forms_keep_linux_only() {
    for (name, words) in [
        ("setup", vec!["run"]),
        ("setup", vec!["--confirm", "run"]),
        ("setup", vec!["open"]),
        ("setup", vec!["--confirm"]),
        ("setup", vec!["--answers-file=/tmp/a.json"]),
        ("setup", vec!["--answers-file", "/tmp/a.json"]),
        ("setup", vec!["--bogus"]),
        ("status", vec!["foo"]),
        ("status", vec!["run", "--once"]),
        ("status", vec!["open"]),
        ("status", vec!["--confirm"]),
        ("status", vec!["--machine"]),
        ("status", vec!["--json", "--human"]),
        ("session", vec![]),
        ("session", vec!["open"]),
        ("session", vec!["runx"]),
        ("project", vec![]),
        ("project", vec!["limits"]),
        ("project", vec!["openx"]),
        ("agent", vec![]),
        ("agent", vec!["retirex"]),
        ("agent", vec!["lead"]),
        ("runner", vec![]),
        ("runner", vec!["other"]),
        ("runner", vec!["start"]),
        ("runner", vec!["stop"]),
        ("runner", vec!["watchdog"]),
        ("review", vec![]),
        ("review", vec!["other"]),
    ] {
        let mut argv = vec![name.to_string()];
        argv.extend(words.iter().map(ToString::to_string));
        assert_linux_only(name, &argv);
    }
}

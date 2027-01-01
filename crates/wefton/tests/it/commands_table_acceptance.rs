//! ACCEPTANCE:
//! Every command group and subcommand of the installed dispatch answers exactly as the
//! golden captured on the base before the command table split (help text, one unknown
//! word per group, and missing-flag calls of the subcommands that cannot change the host).
use std::io::Write;
use std::path::{Path, PathBuf};
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};

const GROUPS: &[(&str, &[&str])] = &[
    (
        "agent",
        &["ask", "list", "retire", "spawn", "set-model", "resume"],
    ),
    ("backup", &["create", "restore"]),
    ("context", &["set", "show", "clear"]),
    ("desktop", &["start", "tree", "find", "act", "shot", "stop"]),
    (
        "dispatch",
        &["plan", "launch", "show", "record", "telemetry", "check"],
    ),
    ("doctor", &[]),
    (
        "find",
        &[
            "symbol", "refs", "callers", "callees", "impact", "text", "files", "related", "outline",
        ],
    ),
    (
        "index",
        &["build", "status", "verify", "prune", "experiment"],
    ),
    (
        "leader",
        &["status", "acquire", "renew", "release", "transfer"],
    ),
    (
        "library",
        &["add", "find", "index", "list", "remove", "status", "wiki"],
    ),
    ("login", &["codex", "revoke", "status"]),
    ("maintenance", &[]),
    ("message", &["withdraw", "retry", "settle"]),
    ("mod", &["list", "check", "copy", "use"]),
    ("project", &["open", "limits", "memory"]),
    ("red-list", &["add", "list", "remove"]),
    ("resource", &["require"]),
    ("result", &["ack"]),
    ("review", &["assign", "record", "verify"]),
    (
        "runner",
        &["start", "stop", "status", "run", "resume", "watchdog"],
    ),
    ("runtime-hold", &["clear"]),
    (
        "sandbox",
        &[
            "explain",
            "probe",
            "clear-grant",
            "prove",
            "revoke",
            "setup",
            "space",
        ],
    ),
    ("scorecard", &[]),
    ("session", &["run"]),
    ("setup", &[]),
    ("skill", &["add", "list", "remove", "route"]),
    ("status", &[]),
    ("inbox", &[]),
    ("task", &["close", "precheck", "report", "create", "show"]),
    ("usage", &["status", "report", "alerts"]),
    ("wait", &[]),
    ("search", &[]),
    ("relations", &[]),
    ("outline", &[]),
    ("index-status", &[]),
    ("web", &["fetch"]),
    ("browser", &["open", "snap", "find", "act", "shot", "close"]),
];

/// Groups whose handler is never called here: they may sign in, start processes, run
/// host checks or change the data directory even when an argument is wrong.
const NO_HANDLER_CALL: &[&str] = &["doctor", "login", "maintenance", "setup", "sandbox"];

/// Subcommands called with no flags at all (their handler refuses before any effect).
const MISSING_FLAGS: &[(&str, &str)] = &[
    ("agent", "ask"),
    ("agent", "retire"),
    ("agent", "spawn"),
    ("agent", "set-model"),
    ("agent", "resume"),
    ("backup", "create"),
    ("desktop", "start"),
    ("desktop", "tree"),
    ("desktop", "find"),
    ("desktop", "act"),
    ("desktop", "shot"),
    ("desktop", "stop"),
    ("leader", "status"),
    ("leader", "acquire"),
    ("leader", "renew"),
    ("leader", "release"),
    ("leader", "transfer"),
    ("library", "add"),
    ("library", "find"),
    ("library", "remove"),
    ("message", "withdraw"),
    ("message", "retry"),
    ("message", "settle"),
    ("mod", "list"),
    ("mod", "check"),
    ("mod", "copy"),
    ("mod", "use"),
    ("project", "open"),
    ("project", "limits"),
    ("red-list", "add"),
    ("red-list", "remove"),
    ("resource", "require"),
    ("result", "ack"),
    ("review", "assign"),
    ("review", "record"),
    ("review", "verify"),
    ("runner", "status"),
    ("runner", "stop"),
    ("runtime-hold", "clear"),
    ("session", "run"),
    ("skill", "add"),
    ("skill", "list"),
    ("skill", "remove"),
    ("skill", "route"),
    ("task", "close"),
    ("task", "precheck"),
    ("task", "report"),
    ("task", "create"),
    ("task", "show"),
    ("usage", "report"),
    ("usage", "alerts"),
    ("web", "fetch"),
    ("browser", "open"),
    ("browser", "find"),
    ("browser", "act"),
];

fn backup_owner(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "backup owner called with {argv:?}").expect("write");
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn task_owner(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "task owner called with {argv:?}").expect("write");
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn version(
    _: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "version owner").expect("write");
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn context(data_dir: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: data_dir.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    }
}

fn probes() -> Vec<Vec<String>> {
    let words = |items: &[&str]| items.iter().map(|word| (*word).to_owned()).collect();
    let mut probes: Vec<Vec<String>> = vec![
        words(&["--help"]),
        words(&["help"]),
        words(&["version", "--help"]),
        words(&["cmdsplit-unknown-command"]),
    ];
    for (group, subcommands) in GROUPS {
        // WIN-DISPATCH-01: dispatch is Linux-only (its handler needs
        // the Linux execution inputs), so the Windows command table
        // has no dispatch group at all. Probing it there could only
        // record unknown-command refusals, never the real handler.
        if *group == "dispatch" && !cfg!(target_os = "linux") {
            continue;
        }
        probes.push(words(&[group, "--help"]));
        for sub in *subcommands {
            probes.push(words(&[group, sub, "--help"]));
        }
        // A terminal query otherwise scans the checkout and prints a
        // cursor that depends on its files and the live scan deadline.
        if *group == "search" {
            probes.push(words(&[group, "cmdsplit-probe", "--source", "docs"]));
        } else if *group == "relations" && cfg!(target_os = "linux") {
            probes.push(words(&[group, "cmdsplit-probe", "--path", "absent.rs"]));
        } else if !NO_HANDLER_CALL.contains(group) {
            probes.push(words(&[group, "cmdsplit-probe"]));
        }
    }
    for (group, sub) in MISSING_FLAGS {
        probes.push(words(&[group, sub]));
    }
    if cfg!(target_os = "linux") {
        probes.push(words(&["update", "--help"]));
    }
    probes
}

fn scrub(text: &str, root: &Path) -> String {
    let raw = root.to_string_lossy().into_owned();
    let escaped = raw.replace('\\', "\\\\");
    let scrubbed = text.replace(&escaped, "<TMP>").replace(&raw, "<TMP>");
    // Live-scan cursor fingerprints name the dirty files of whatever
    // worktree the test happens to run in; pin them like timestamps.
    scrub_cursor(&scrubbed)
}

fn scrub_cursor(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("next_cursor=v3:") {
        out.push_str(&rest[..at]);
        out.push_str("next_cursor=<cursor>");
        let tail = &rest[at..];
        let end = tail.find([' ', '"', '\\', '\n']).unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn capture(root: &Path) -> String {
    let data = root.join("data-missing");
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let mut names: Vec<&str> = handlers.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    let mut report = format!("handlers: {}\n", names.join(" "));
    report.push_str(&builtin_digest_line());
    let registry =
        wefton_cli::compose::installed_command_registry(context(&data), version, &handlers)
            .expect("build the installed registry");
    for spec in registry.commands() {
        report.push_str(&format!(
            "spec {} | {} | {}\n",
            spec.group,
            spec.subcommands.join(","),
            spec.usage.join(" || ")
        ));
    }
    // Store whitespace exactly, with one line per stream. The first probe
    // pins full help, so identical repetitions can refer to that response.
    let mut help = None;
    for argv in probes() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let exit = match wefton_cli::compose::run_installed_command_with_handlers(
            &argv,
            context(&data),
            version as OutputHandler,
            &handlers,
            &mut out,
            &mut err,
        ) {
            Ok(exit) => format!("{exit:?}"),
            Err(failure) => format!(
                "composition {:?} {} {:?}",
                failure.cause.code, failure.cause.message, failure.cause.details
            ),
        };
        let out = scrub(&String::from_utf8_lossy(&out), root);
        let err = scrub(&String::from_utf8_lossy(&err), root);
        let stdout = if help.as_ref() == Some(&out) {
            "= --help".to_owned()
        } else {
            serde_json::to_string(&out).unwrap()
        };
        if argv == ["--help"] {
            help = Some(out);
        }
        report.push_str(&format!(
            "$ {}\nexit {exit}\nstdout {stdout}\nstderr {}\n",
            argv.join(" "),
            serde_json::to_string(&err).unwrap()
        ));
    }
    scrub(&report, root)
}

fn builtin_digest_line() -> String {
    let builtin = wefton_mods::builtin::builtin().expect("load the builtin mod");
    format!(
        "builtin mod digest: {}\n",
        wefton_mods::short_digest(&builtin.digest)
    )
}

#[test]
fn builtin_mod_digest_matches_both_goldens() {
    // Windows refuses `mod list`, but its fixture still records the same
    // embedded mod. Check its digest on either host through the real loader.
    let digest_line = builtin_digest_line();
    for platform in ["linux", "windows"] {
        let file = golden_path().with_file_name(format!("commands_table_{platform}.txt"));
        let golden = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            golden.lines().nth(1),
            Some(digest_line.trim_end()),
            "{} must record the computed builtin digest",
            file.display()
        );
    }
    let builtin = wefton_mods::builtin::builtin().unwrap();
    let listed = format!(
        "  {} {} digest {}\n",
        builtin.manifest.id,
        builtin.manifest.version,
        wefton_mods::short_digest(&builtin.digest)
    );
    let linux =
        std::fs::read_to_string(golden_path().with_file_name("commands_table_linux.txt")).unwrap();
    let quoted = serde_json::to_string(&listed).unwrap();
    assert!(linux.contains(quoted.trim_matches('"')), "{listed}");
    let mod_golden: serde_json::Value =
        serde_json::from_str(include_str!("golden/mod/list.json")).unwrap();
    assert!(
        mod_golden["minimal"]["stdout"]
            .as_str()
            .unwrap()
            .ends_with(&listed),
        "mod list golden must print the same builtin digest: {mod_golden}"
    );
}

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/it/data")
        .join(format!("commands_table_{}.txt", std::env::consts::OS))
}

/// Set in the child run that does the comparison under a pinned environment.
const CHILD_MARK: &str = "WEFTON_CMDSPLIT_TABLE_CHILD";

/// The dispatch picks its language from WEFTON_LANG, LC_ALL, LC_MESSAGES and LANG of the
/// process, so the comparison runs in a child of this test binary with those pinned to
/// English and every other WEFTON_* variable removed: the golden then holds on every host.
#[test]
fn installed_dispatch_matches_the_base_golden() {
    if std::env::var_os(CHILD_MARK).is_some() {
        compare_with_golden();
        return;
    }
    let mut child = wefton_testkit::command_from(std::env::current_exe().expect("test binary"));
    child.args([
        "commands_table_acceptance::installed_dispatch_matches_the_base_golden",
        "--exact",
        "--nocapture",
        "--test-threads=1",
    ]);
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("WEFTON_") || text.starts_with("LC_") || text == "LANG" {
            child.env_remove(&name);
        }
    }
    let output = child
        .env("WEFTON_LANG", "en")
        .env(CHILD_MARK, "1")
        .output()
        .expect("run the pinned child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "pinned child run failed ({}), see its output above",
        output.status
    );
}

/// The NO_HANDLER_CALL groups get no golden handler probe, so their wiring is checked
/// here: each argv reaches the group's own handler and is refused there, before any
/// host check, sign-in or network use (writes stay in the scratch data dir), with text
/// no other handler prints
/// (on Windows `setup` refuses invalid arguments with the shared linux_only text,
/// which still differs from every non-linux_only handler). Groups
/// without a handler on a target are pinned by the golden's handler list and specs.
#[cfg(target_os = "linux")]
const HANDLER_PROBES: &[(&[&str], &str)] = &[
    (
        &["doctor", "cmdsplit-probe"],
        "unknown option for doctor: cmdsplit-probe",
    ),
    (
        &["maintenance", "--kind", "cmdsplit-probe"],
        "kind must be state, volume, worktree or container",
    ),
    (
        &["setup", "--operation", "cmdsplit-probe"],
        "unknown setup operation",
    ),
];
#[cfg(windows)]
const HANDLER_PROBES: &[(&[&str], &str)] = &[
    (
        &["doctor", "cmdsplit-probe"],
        "unknown option for doctor: cmdsplit-probe",
    ),
    (
        &["login", "--cmdsplit-probe"],
        "Use wefton login codex, login status, or login revoke codex.",
    ),
    (&["sandbox", "cmdsplit-probe"], "sandbox needs an action"),
    (
        &["sandbox", "setup", "--cmdsplit-probe"],
        "unknown option: --cmdsplit-probe",
    ),
    (
        &["setup", "cmdsplit-probe"],
        "This use of `wefton setup cmdsplit-probe` is available only on Linux",
    ),
    (
        &["maintenance", "--kind", "cmdsplit-probe"],
        "kind must be state, volume, worktree or container",
    ),
];
#[cfg(not(any(target_os = "linux", windows)))]
const HANDLER_PROBES: &[(&[&str], &str)] = &[];

fn assert_handlers_are_wired(root: &Path) {
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    // An existing empty data dir: the dispatch refuses a missing one before the handler.
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("create the scratch data dir");
    let mut wrong = Vec::new();
    for (words, expected) in HANDLER_PROBES {
        let argv: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = match wefton_cli::compose::run_installed_command_with_handlers(
            &argv,
            context(&data),
            version as OutputHandler,
            &handlers,
            &mut out,
            &mut err,
        ) {
            Ok(exit) => format!("{exit:?}"),
            Err(failure) => format!("composition {}", failure.cause.message),
        };
        let text = format!(
            "{exit}
{}{}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        if !text.contains(expected) || exit == "Success" {
            wrong.push(format!(
                "`{}` did not reach the {} handler (expected {expected:?}): {text}",
                argv.join(" "),
                argv[0]
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{}",
        wrong.join(
            "
"
        )
    );
}

fn compare_with_golden() {
    let root = std::env::temp_dir().join(format!("cmdsplit-handlers-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create the scratch root");
    assert_handlers_are_wired(&root);
    let _ = std::fs::remove_dir_all(&root);
    let root = std::env::temp_dir().join(format!("cmdsplit-table-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create the scratch root");
    let actual = capture(&root);
    let _ = std::fs::remove_dir_all(&root);
    let expected = std::fs::read_to_string(golden_path()).unwrap_or_default();
    if let Some(first) = table_difference(&actual, &expected) {
        println!("-----BEGIN COMMANDS TABLE-----\n{actual}-----END COMMANDS TABLE-----");
        panic!(
            "installed dispatch differs from {} at line {}: actual {:?} expected {:?}",
            golden_path().display(),
            first + 1,
            actual.lines().nth(first),
            expected.lines().nth(first)
        );
    }
    // A fix made for one target that changes this target's dispatch (one
    // handler more or less, one changed refusal) fails this comparison.
    for drifted in [
        actual.replacen("handlers: ", "handlers: drifted ", 1),
        actual.replacen("\nexit ", "\nexit drifted ", 1),
    ] {
        assert!(
            table_difference(&drifted, &expected).is_some(),
            "a changed line of the {} golden must fail the comparison",
            std::env::consts::OS
        );
    }
}

/// The index of the first line where the installed dispatch differs from the
/// golden, or None when they match exactly.
fn table_difference(actual: &str, expected: &str) -> Option<usize> {
    if actual == expected {
        return None;
    }
    Some(
        actual
            .lines()
            .zip(expected.lines())
            .position(|(left, right)| left != right)
            .unwrap_or_else(|| actual.lines().count().min(expected.lines().count())),
    )
}

/// Cross-platform verification that `commands_table_windows.txt` matches the exact Windows
/// handler projection for `find` and `index` (`WindowsState::Pending("not_registered")`),
/// calibrated against a platform-neutral registered command in the Windows golden first.
#[test]
fn windows_golden_matches_unregistered_find_and_index_probes() {
    if std::env::var_os(CHILD_MARK).is_none() {
        let mut child = wefton_testkit::command_from(std::env::current_exe().expect("test binary"));
        child.args([
            "commands_table_acceptance::windows_golden_matches_unregistered_find_and_index_probes",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ]);
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if text.starts_with("WEFTON_") || text.starts_with("LC_") || text == "LANG" {
                child.env_remove(&name);
            }
        }
        let output = child
            .env("WEFTON_LANG", "en")
            .env(CHILD_MARK, "1")
            .output()
            .expect("run pinned windows golden check");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "pinned windows golden check failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    fn stub_owner(
        _: &[String],
        _: &GlobalContext,
        _: &mut dyn Write,
    ) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        Ok(wefton_cli::cli_output::ExitCode::Success)
    }
    let win_handlers: Vec<(&'static str, OutputHandler)> = wefton::commands::table()
        .into_iter()
        .filter_map(|entry| {
            let h = match entry.group {
                "backup" => Some(backup_owner as OutputHandler),
                "task" => Some(task_owner as OutputHandler),
                // `login`, `sandbox` and `doctor` gate their `windows`
                // handler with `#[cfg(windows)]`. The stubs stand in on
                // other targets. None of the probes invoke these three.
                "login" | "sandbox" | "doctor" => Some(stub_owner as OutputHandler),
                _ => entry.windows,
            }?;
            Some((entry.group, h))
        })
        .collect();
    assert!(
        !win_handlers
            .iter()
            .any(|(g, _)| *g == "find" || *g == "index"),
        "find and index must remain unregistered on Windows while CI-06 Windows is pending"
    );
    let root = std::env::temp_dir().join(format!("cmdsplit-win-sim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let data = root.join("data-missing");
    let win_ctx = GlobalContext {
        data_dir: data.clone(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "windows".into(),
    };
    let registry = wefton_cli::compose::installed_command_registry_for_target(
        win_ctx.clone(),
        version,
        &win_handlers,
        true,
    )
    .unwrap();
    let render_probe = |argv: &[String]| -> String {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let exit =
            match wefton_cli::cli_dispatch::dispatch(argv, &registry, &win_ctx, &mut out, &mut err)
            {
                Ok(exit) => format!("{exit:?}"),
                Err(cause) => format!(
                    "composition {:?} {} {:?}",
                    cause.code, cause.message, cause.details
                ),
            };
        let out = scrub(&String::from_utf8_lossy(&out), &root);
        let err = scrub(&String::from_utf8_lossy(&err), &root);
        // The top help explains checks and points to the guide.
        let stdout =
            if out.starts_with("Usage: wefton <command> [options]\n\nWho decides what is run?") {
                "= --help".to_owned()
            } else {
                serde_json::to_string(&out).unwrap()
            };
        format!(
            "$ {}\nexit {exit}\nstdout {stdout}\nstderr {}\n",
            argv.join(" "),
            serde_json::to_string(&err).unwrap()
        )
    };
    let win_golden = include_str!("data/commands_table_windows.txt").replace("\r\n", "\n");

    let mut names: Vec<_> = win_handlers.iter().map(|(group, _)| *group).collect();
    names.sort_unstable();
    assert_eq!(
        win_golden.lines().next().unwrap(),
        format!("handlers: {}", names.join(" "))
    );

    // Both groups are registered on Windows. Help comes from the registry,
    // but every execution probe must reach the Windows refusal handler.
    for group in ["web", "browser"] {
        let spec = registry
            .commands()
            .into_iter()
            .find(|spec| spec.group == group)
            .unwrap();
        let line = format!(
            "spec {group} | {} | {}",
            spec.subcommands.join(","),
            spec.usage.join(" || ")
        );
        assert!(win_golden.lines().any(|row| row == line), "{line}");
        let mut counts = (0, 0);
        for argv in probes().into_iter().filter(|argv| argv[0] == group) {
            let block = render_probe(&argv);
            if argv.iter().any(|arg| arg == "--help") {
                counts.0 += 1;
                assert!(block.contains("exit Success"), "{block}");
            } else {
                counts.1 += 1;
                assert!(block.contains("linux_only"), "{block}");
            }
            assert!(
                win_golden.contains(&block),
                "Windows golden lost probe:\n{block}"
            );
        }
        assert!(
            counts.0 > 0 && counts.1 > 0,
            "missing {group} help or refusal probes"
        );
    }

    // Calibrate using a registered command (`context clear --help` renders
    // identically on both targets).
    let calibration = render_probe(&["context".into(), "clear".into(), "--help".into()]);
    assert!(
        win_golden.contains(&calibration),
        "calibration failed: simulated Windows dispatch drifted from existing `context clear --help` golden!\n{calibration}"
    );

    // 2. Render exact unregistered `find` and `index` blocks and assert they match `commands_table_windows.txt`.
    // `relations` and `outline` are likewise unregistered on Windows
    // (`windows: None` in the agent-tools entries) and refuse through
    // the same platform list, so they are covered the same way.
    let render_group = |group: &str, subs: &[&str]| -> String {
        let mut rendered = render_probe(&[group.into(), "--help".into()]);
        for &sub in subs {
            rendered.push_str(&render_probe(&[group.into(), sub.into(), "--help".into()]));
        }
        rendered.push_str(&render_probe(&[group.into(), "cmdsplit-probe".into()]));
        rendered
    };
    let mut rendered = String::new();
    for &(group, subs) in GROUPS {
        if group != "find" && group != "index" {
            continue;
        }
        rendered.push_str(&render_group(group, subs));
    }
    let mut slim = String::new();
    for &(group, subs) in GROUPS {
        if group != "relations" && group != "outline" {
            continue;
        }
        slim.push_str(&render_group(group, subs));
    }
    let _ = std::fs::remove_dir_all(&root);
    let expected_seq = format!("{rendered}$ leader --help\n");
    assert!(
        win_golden.contains(&expected_seq),
        "commands_table_windows.txt is missing exact unregistered find/index blocks!\n---EXPECTED BLOCK START---\n{rendered}---EXPECTED BLOCK END---"
    );
    let expected_slim = format!("{slim}$ index-status --help\n");
    assert!(
        win_golden.contains(&expected_slim),
        "commands_table_windows.txt is missing exact unregistered relations/outline blocks!\n---EXPECTED BLOCK START---\n{slim}---EXPECTED BLOCK END---"
    );
}

#[test]
fn round4_library_routes_match_both_platforms() {
    let root = tempfile::tempdir().unwrap();
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let registry =
        wefton_cli::compose::installed_command_registry(context(root.path()), version, &handlers)
            .unwrap();
    for spec in registry
        .commands()
        .iter()
        .filter(|s| matches!(s.group.as_ref(), "library" | "search"))
    {
        let row = format!(
            "spec {} | {} | {}",
            spec.group,
            spec.subcommands.join(","),
            spec.usage.join(" || ")
        );
        for platform in ["linux", "windows"] {
            let file = golden_path().with_file_name(format!("commands_table_{platform}.txt"));
            assert!(
                std::fs::read_to_string(file)
                    .unwrap()
                    .lines()
                    .any(|line| line == row),
                "{platform}: {row}"
            );
        }
        assert!(row.contains("--byte-budget"), "{row}");
        if spec.group == "library" {
            assert!(
                row.contains("library wiki ") && row.contains("--no-embed"),
                "{row}"
            );
        }
    }
}

#[test]
fn commands_table_backup_verify_is_catalogued() {
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let registry = wefton_cli::compose::installed_command_registry(
        context(Path::new("missing-data")),
        version,
        &handlers,
    )
    .expect("registry");
    let backup = registry
        .commands()
        .into_iter()
        .find(|spec| spec.group == "backup")
        .expect("backup");
    assert!(
        backup.subcommands.iter().any(|sub| sub == "verify"),
        "backup verify missing from catalogue"
    );
}

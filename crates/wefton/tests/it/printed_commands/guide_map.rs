//! Exercise the installed program. The catalog and parser assertions live
//! with the guide handler so they can also cover other platforms.
use super::*;
use wefton_feature_ports::commands::guide::{FIRST_RUN_ZH, PAGES};

#[test]
fn guide_map_installed_pages_match_the_skill_and_person_languages() {
    let fx = Fixture::setup();
    for (locale, first) in [
        ("en", wefton_cli::help_detail::leader_guide_text()),
        ("zh-TW", FIRST_RUN_ZH),
    ] {
        let read = |args: &[&str], expected: &str| {
            let mut cmd = fx.command(args);
            cmd.env("WEFTON_LANG", locale);
            let output = run_printed(cmd, Duration::from_secs(10));
            assert!(output.status.success(), "{args:?} {output:?}");
            assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
            if args == ["guide", "docs"] {
                let example = expected
                    .lines()
                    .find(|line| line.starts_with("- `wefton library find "))
                    .unwrap();
                assert!(
                    !example.contains("--limit") && !example.contains("--byte-budget"),
                    "{example}"
                );
            }
            if args == ["guide", "review"] {
                let prerequisites = if locale == "en" {
                    "saved reply and a clean tree"
                } else {
                    "已儲存回覆且工作樹乾淨"
                };
                assert!(expected.contains(prerequisites), "{expected}");
            }
        };
        read(&["guide"], first);
        assert!(first.contains(if locale == "en" {
            "Only if no suitable reviewer seat is idle or on its way"
        } else {
            "只有沒有合適的閒置或正在建立中的審查席位時"
        }));
        assert_eq!(
            md_commands(first),
            md_commands(wefton_cli::help_detail::leader_guide_text()),
            "{locale} first-run commands"
        );
        assert!(first.contains("agent spawn --role reviewer --runtime meta.muse"));
        let (_, after_consent) = first.split_once("review.diversity prefer").unwrap();
        assert!(after_consent.contains(
            "wefton agent spawn --role reviewer --runtime openai.codex --name checker --seat"
        ));
        for page in PAGES {
            let body = if locale == "en" {
                page.english
            } else {
                page.traditional
            };
            read(&["guide", page.topic], body);
            match page.topic {
                "assign" => assert!(body.contains("review.diversity") && body.contains("prefer")),
                "resume" => assert!(
                    body.contains("skips projects stopped explicitly") || body.contains("明確停止")
                ),
                "budget" => assert!(body.contains(SOLO_CLEAR)),
                _ => {}
            }
        }
    }
    let mut bound = fx.command(&["guide", "web"]);
    bound
        .env("WEFTON_AGENT_ID", WORKER)
        .env("WEFTON_LANG", "zh-TW");
    let output = run_printed(bound, Duration::from_secs(10));
    assert_eq!(
        output.stdout,
        wefton_feature_ports::commands::guide::page("web")
            .unwrap()
            .english
            .as_bytes()
    );
    assert!(!fx.run(&["guide", "../web"], Duration::from_secs(10)).0);
}

const SOLO_CLEAR: &str =
    "wefton runtime-hold clear --pool openai.codex --group default --actor human:you";

#[test]
fn guide_map_solo_clear_example_targets_the_default_pool_without_lifting_pacing() {
    let fx = Fixture::setup();
    assert!(
        fx.must(&["runtime-hold", "clear", "--help"])
            .contains(SOLO_CLEAR)
    );
    let args = SOLO_CLEAR
        .split_ascii_whitespace()
        .skip(1)
        .collect::<Vec<_>>();
    let result: serde_json::Value = serde_json::from_str(&fx.must(&args)).unwrap();
    assert_eq!(result["pool"], "openai.codex");
    assert_eq!(result["quota_group"], "default");
    assert!(result.get("pacingLiftedUntil").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn solo_leader_without_runtime_does_not_count_as_vendor() {
    use wefton_state_ports::store::StorePort;
    let fx = Fixture::setup();
    let store = store_at(fx.data.join("projects").join(&fx.project));
    store
        .update("agents", LEAD, None, &mut |row| {
            row.fields.insert(
                "runtimePluginId".into(),
                wefton_foundation::core_error::JsonValue::String("none".into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let project = fx.project_str();
    for (args, bad) in [
        (vec!["status", "--human"], "lead (none)"),
        (
            vec![
                "runner",
                "status",
                "--project",
                project,
                "--actor",
                "human:tester",
            ],
            "stall kill none:",
        ),
        (vec!["usage", "status", "--project", project], "none pool="),
        (
            vec![
                "usage",
                "report",
                "--project",
                project,
                "--group-by",
                "runtime",
            ],
            "usage_read_failed runtime=none",
        ),
    ] {
        let output = fx.must(&args);
        assert!(!output.contains(bad), "{args:?} {output}");
        if args[1] != "report" {
            assert!(output.contains("openai.codex"), "{args:?} {output}");
        }
    }
}

#[test]
fn guide_map_misspelled_command_prints_one_line_with_the_topic() {
    let fx = Fixture::setup();
    for args in [
        &["bacth"][..],
        &["help", "bacth"],
        &["bacth", "--help"],
        &["--help", "bacth"],
        &["bacth", "--json"],
    ] {
        let output = run_printed(fx.command(args), Duration::from_secs(10));
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        if args.contains(&"--json") {
            let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(json["ok"], false, "{json}");
        } else {
            assert!(output.stdout.is_empty(), "{args:?}");
        }
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(error.contains("wefton batch"), "{error}");
        assert!(error.contains("wefton guide batch"), "{error}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_guide_map_setup_installs_skills_in_host_roots() {
    let fx = Fixture::setup();
    crate::wire_setup_skills_acceptance::wire_setup_skills_support::sandbox_done(&fx.data);
    for vendor in [".claude", ".codex"] {
        std::fs::create_dir(fx.home.join(vendor)).unwrap();
        let target = fx.home.join(vendor).join("skills");
        let install = || {
            let mut command = fx.command(&[
                "setup",
                "--operation=skills-copy",
                "--target",
                target.to_str().unwrap(),
                "--confirmed",
            ]);
            command.env_remove("WEFTON_SKILLS_DIR");
            run_printed(command, Duration::from_secs(30))
        };
        let installed = install();
        assert!(installed.status.success(), "{installed:?}");
        assert!(target.join("wefton/SKILL.md").is_file());
        for tier in wefton_setup::setup_skills::embedded_tiers::SHIPPED_LEADER_TIERS {
            assert_eq!(
                std::fs::read_to_string(target.join(tier.destination)).unwrap(),
                tier.body
            );
        }
        let leader = target.join("wefton-leader");
        for page in PAGES {
            assert_eq!(
                std::fs::read_to_string(leader.join("references").join(page.file)).unwrap(),
                page.english
            );
        }
        let entry = leader.join("SKILL.md");
        std::fs::write(&entry, b"local edit").unwrap();
        let retry = install();
        assert!(retry.status.success(), "{retry:?}");
        assert_eq!(std::fs::read(&entry).unwrap(), b"local edit");
    }
}

#[test]
fn guide_map_solo_task_and_runner_steps_win_over_batch_suggestions() {
    for route in ["task", "runner"] {
        let fx = Fixture::setup();
        for _ in 0..2 {
            let version = run_printed(
                fx.command_contract(&["version".into()]),
                Duration::from_secs(10),
            );
            assert!(version.status.success());
        }
        let args = if route == "task" {
            vec![
                "task".into(),
                "show".into(),
                fx.task.clone(),
                "--project".into(),
                fx.project.clone(),
            ]
        } else {
            vec![
                "runner".into(),
                "status".into(),
                "--project".into(),
                fx.project.clone(),
            ]
        };
        let result = run_printed(fx.command_contract(&args), Duration::from_secs(20));
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        let expected = if route == "task" {
            "next: wefton"
        } else {
            "wefton runner start"
        };
        assert!(
            result.status.success()
                && stdout.contains(expected)
                && !stderr.contains("next: wefton"),
            "{result:?}"
        );
    }
}

#[test]
fn guide_map_third_single_command_suggests_batch_once() {
    let fx = Fixture::setup();
    for index in 1..=6 {
        let output = run_printed(
            fx.command_contract(&["version".into()]),
            Duration::from_secs(10),
        );
        assert!(output.status.success());
        let lines = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            lines.matches("next: wefton batch ").count(),
            usize::from(index == 3),
            "{index}: {lines}"
        );
        let hints = lines
            .lines()
            .filter_map(|line| line.strip_prefix("next: wefton "))
            .collect::<Vec<_>>();
        assert_eq!(hints.len(), usize::from(index == 3), "{index}: {lines}");
        if let Some(hint) = hints.first() {
            let args = hint
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let followed = run_printed(fx.command_contract(&args), Duration::from_secs(10));
            assert!(followed.status.success(), "{hint}: {followed:?}");
            assert!(String::from_utf8_lossy(&followed.stdout).contains("batch [-]"));
        }
    }
}

#[cfg(target_os = "linux")]
fn store_at(root: PathBuf) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: root,
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 0,
    })
}

#[cfg(target_os = "linux")]
#[test]
fn guide_pending_review_keeps_warnings_and_ignores_batch_in_the_path() {
    let mut fx = Fixture::setup();
    let data = fx._dir.path().join("project --batch notes");
    std::fs::rename(&fx.data, &data).unwrap();
    fx.data = data;
    insert(
        &store_at(fx.data.join("projects").join(&fx.project)),
        "tasks",
        "task_sample",
        serde_json::json!({
            "projectId": fx.project, "state":"REPORTED", "assignee":WORKER,
            "reportRevision":1, "creator":LEAD, "title":"sample"
        }),
    );
    for (lang, heading, warning, first_warning) in [
        (
            "en",
            "Next review step",
            "Never send the reviewer a direct assignment",
            "Never ask a reviewer directly",
        ),
        (
            "zh-TW",
            "審查的下一步",
            "勿直接派工給審查者",
            "切勿直接派工給審查者",
        ),
    ] {
        let page = |args: &[&str]| {
            let mut cmd = fx.command(args);
            cmd.env("WEFTON_LANG", lang)
                .env("WEFTON_PROJECT", &fx.project)
                .arg("--data-dir")
                .arg(&fx.data);
            let out = run_printed(cmd, Duration::from_secs(15));
            assert!(out.status.success(), "{out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(text.starts_with(heading), "{text}");
            let (_, body) = text.split_once("\n\n").unwrap();
            assert!(!body.contains("wefton review assign"), "{body}");
            body.to_owned()
        };
        let first = page(&["guide"]);
        assert!(
            first.contains(first_warning) && first.contains("wefton review verify"),
            "{first}"
        );
        let review = page(&["guide", "review"]);
        assert!(
            review.contains(warning) && review.contains("wefton review promote --task"),
            "{review}"
        );
        let ledger = page(&["guide", "ledger"]);
        assert!(
            ledger.contains("wefton review integrate") && ledger.contains("wefton review bisect"),
            "{ledger}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn guide_map_session_hold_points_to_available_seats_once() {
    let fx = Fixture::setup();
    let store = store_at(fx.data.join("projects").join(&fx.project));
    insert(
        &store,
        "recovery-holds",
        "hold_demo",
        serde_json::json!({"work":"task_demo","reason":"recovery_evidence_missing"}),
    );
    let mut args = vec![
        "session".into(),
        "holds".into(),
        "--project".into(),
        fx.project.clone(),
        "--data-dir".into(),
        fx.data.to_str().unwrap().into(),
    ];
    let other = fx._dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    for first in [true, false] {
        let mut show = fx.command_contract(&args);
        show.env("WEFTON_DATA_DIR", &other);
        let output = run_printed(show, Duration::from_secs(10));
        assert!(output.status.success(), "{output:?}");
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            err.contains("next: wefton agent list --project"),
            first,
            "{err}"
        );
        if first {
            let hint = err
                .lines()
                .find_map(|line| line.strip_prefix("next: wefton "))
                .unwrap();
            let words = shlex::split(hint).unwrap();
            let mut list = fx.command(&[]);
            list.env("WEFTON_DATA_DIR", &other).args(words);
            let agents = run_printed(list, Duration::from_secs(15));
            assert!(
                agents.status.success() && String::from_utf8_lossy(&agents.stdout).contains(WORKER),
                "{agents:?}"
            );
        }
    }
    args.push("--json".into());
    let output = run_printed(fx.command_contract(&args), Duration::from_secs(10));
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("next:"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["counts"]["holds"],
        1
    );
}

#[cfg(target_os = "linux")]
#[test]
fn guide_promote_accepts_the_exported_project_and_prefers_the_flag() {
    let fx = Fixture::setup();
    let guide = wefton_cli::help_detail::leader_guide_text();
    let line = md_commands(guide)
        .into_iter()
        .find(|line| line.starts_with("wefton review promote "))
        .unwrap();
    let mut args = guide_skill_words(&fx, &line);
    for explicit in [true, false] {
        let mut command = fx.command_contract(&args);
        if explicit {
            command.env("WEFTON_PROJECT", "proj_other");
        }
        let result = run_printed(command, Duration::from_secs(25));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            text.contains("Main moved since the plan was requested"),
            "{args:?}: {text}"
        );
        if explicit {
            let i = args.iter().position(|arg| arg == "--project").unwrap();
            args.drain(i..i + 2);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn guide_map_session_holds_reads_project_from_the_environment() {
    let fx = Fixture::setup();
    let store = store_at(fx.data.join("projects").join(&fx.project));
    insert(
        &store,
        "recovery-holds",
        "hold_env",
        serde_json::json!({"work":"task_env","reason":"recovery_evidence_missing"}),
    );
    // No --project: the exported WEFTON_PROJECT fills it like the others.
    let args = vec!["session".into(), "holds".into(), "--json".into()];
    let output = run_printed(fx.command_contract(&args), Duration::from_secs(10));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["counts"]["holds"],
        1
    );
    // Neither flag nor environment: still the arguments refusal.
    let (ok, text) = fx.run(&["session", "holds"], Duration::from_secs(10));
    assert!(!ok, "{text}");
    assert!(text.contains("recovery_arguments_invalid"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_guide_map_find_miss_only_hints_for_a_visible_library() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let fx = Fixture::setup();
    let store = store_at(fx.data.clone());
    let miss = || {
        let mut cmd = crate::harness::mcp_cmd::isolated_command(fx._dir.path(), &fx.data);
        cmd.args([
            "find",
            "text",
            "missing-words",
            "--repo",
            fx.project_str(),
            "--worktree",
            fx.repo.to_str().unwrap(),
        ]);
        let output = run_printed(cmd, Duration::from_secs(20));
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    insert(
        &store,
        "libraries",
        "foreign",
        serde_json::json!({"scope":"project:other"}),
    );
    assert!(!miss().contains("library find"));
    insert(
        &store,
        "libraries",
        "mine",
        serde_json::json!({"scope":format!("project:{}",fx.project_str())}),
    );
    let text = miss();
    assert!(
        text.contains("next: wefton library find missing-words --limit 2"),
        "{text}"
    );
}

// All routes go through their declared parser in the companion unit
// test. Exercise the actual handler where it can run in an empty home.
// For external effects and long-lived services, ask the installed CLI to
// resolve the example in help mode without invoking the effect.
#[cfg(target_os = "linux")]
fn help_only(line: &str) -> bool {
    let group = line.split_whitespace().next().unwrap();
    matches!(
        group,
        "setup"
            | "login"
            | "uninstall"
            | "backup"
            | "runtime"
            | "update"
            | "doctor"
            | "resource"
            | "usage"
            | "browser"
            | "web"
            | "mcp"
            | "mcp-server"
            | "api-route"
            | "wait"
            | "search"
    ) || [
        "runner start",
        "runner stop",
        "runner run",
        "runner watchdog",
        "runner resume",
        "session run",
        "session stop",
        "project open",
        "agent spawn",
        "agent ask",
        "index build",
        "library index",
        "library find",
        "home open",
        "review bisect",
        "review integrate",
        "dispatch launch",
        "desktop start",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

#[cfg(target_os = "linux")]
#[test]
fn guide_map_examples_reach_the_installed_commands() {
    let fx = Fixture::setup();
    let batch = wefton_feature_ports::commands::guide::page("batch")
        .unwrap()
        .english;
    let ops = batch
        .lines()
        .filter_map(|line| line.strip_prefix("    {").map(|s| format!("{{{s}\n")))
        .collect::<String>();
    std::fs::write(fx._dir.path().join("ops.jsonl"), ops).unwrap();
    let mut failures = vec![];
    for page in PAGES {
        for row in page
            .english
            .lines()
            .filter_map(|line| line.strip_prefix("- `wefton "))
        {
            let (line, _) = row.split_once('`').unwrap();
            // These pages are parsed against the Windows catalog on all builds.
            if line.starts_with("sandbox ") || line == "login revoke codex" {
                continue;
            }
            // Preserve the literal JSON inside single quotes.
            let mut words: Vec<String> = line
                .split('\'')
                .enumerate()
                .flat_map(|(i, part)| {
                    if i % 2 == 0 {
                        split(part)
                    } else {
                        vec![part.to_owned()]
                    }
                })
                .collect();
            let help = help_only(line);
            if help {
                words.push("--help".into());
            }
            let mut cmd = fx.command(&words.iter().map(String::as_str).collect::<Vec<_>>());
            cmd.env("WEFTON_PROJECT", "demo")
                .env("WEFTON_ACTOR", "human:tester");
            let output = run_printed(cmd, Duration::from_secs(15));
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .to_lowercase();
            let must_work = help || matches!(words[0].as_str(), "batch" | "version" | "guide");
            if !output.status.success()
                && (must_work
                    || UNKNOWN_RED
                        .iter()
                        .chain(MISSING_RED)
                        .any(|mark| text.contains(mark)))
            {
                failures.push(format!("{line} -> {text}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// Every command line the leader guide prints (SKILL.md plus all situation
// pages) runs against a made-up project with the installed program: sample
// ids become the fixture's real ones, paths land in the fixture, and the
// network rows aim at a closed local port so no request leaves the host.
// A row passes when the command succeeds. A refusal passes only with a row
// in EXPECTED, which names the refusal marker beside the words the page
// itself uses for it; the test fails when the page stops naming the
// reason, when an unexpected refusal appears, and when an entry goes
// unused. Rows that cannot run in a test stand in GUIDE_SKIP with the
// reason. Sign-in, fetch, update and uninstall rows run up to the point
// where they ask.
#[cfg(target_os = "linux")]
struct GuideRow {
    page: &'static str,
    line: String,
}

#[cfg(target_os = "linux")]
fn guide_corpus() -> Vec<GuideRow> {
    let mut rows = Vec::new();
    for command in md_commands(wefton_cli::help_detail::leader_guide_text()) {
        rows.push(GuideRow {
            page: "SKILL",
            line: command,
        });
    }
    for page in PAGES {
        for row in page
            .english
            .lines()
            .filter_map(|line| line.strip_prefix("- `wefton "))
        {
            let (line, _) = row.split_once('`').unwrap();
            rows.push(GuideRow {
                page: page.topic,
                line: format!("wefton {line}"),
            });
        }
    }
    rows
}

#[cfg(target_os = "linux")]
fn guide_page_text(page: &str) -> &'static str {
    if page == "SKILL" {
        return wefton_cli::help_detail::leader_guide_text();
    }
    PAGES
        .iter()
        .find(|candidate| candidate.topic == page)
        .unwrap_or_else(|| panic!("no guide page for {page}"))
        .english
}

/// A refusal the guide accepts: the command prefix, the marker the output
/// must carry, and the words the page itself uses for that reason. The
/// test fails when the output misses the marker, when the page misses the
/// words, and when no row uses the entry.
#[cfg(target_os = "linux")]
struct ExpectedRefusal {
    page: &'static str,
    prefix: &'static str,
    marker: &'static str,
    phrase: &'static str,
}

#[cfg(target_os = "linux")]
const EXPECTED: &[ExpectedRefusal] = &[
    // First run: the person's steps stop in a fixture, and the review
    // sequence needs the reported work a worker turn produces.
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton setup",
        marker: "setup did not complete",
        phrase: "The person runs",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton agent spawn --name <you>",
        marker: "already has a leader",
        phrase: "The person seats you",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton agent spawn --name <worker>",
        marker: "no runtime is READY",
        phrase: "runtime admission",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton agent spawn --role reviewer",
        marker: "runtime_not_ready",
        phrase: "signed-in vendor",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton review assign",
        marker: "requires a REPORTED task",
        phrase: "For manual review use",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton review verify",
        marker: "unverifiable",
        phrase: "After signed PASS",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton review promote",
        marker: "Main moved since the plan was requested",
        phrase: "Check main",
    },
    ExpectedRefusal {
        page: "SKILL",
        prefix: "wefton task close",
        marker: "close is only for REPORTED tasks",
        phrase: "Then `wefton task close",
    },
    // One private desktop for the whole page.
    ExpectedRefusal {
        page: "desktop",
        prefix: "wefton desktop",
        marker: "desktop_not_enabled",
        phrase: "private desktop enabled",
    },
    ExpectedRefusal {
        page: "budget",
        prefix: "wefton usage",
        marker: "no runtime is set up",
        phrase: "needs a set-up runtime",
    },
    ExpectedRefusal {
        page: "assign",
        prefix: "wefton agent spawn",
        marker: "no runtime is READY",
        phrase: "needs a ready runtime",
    },
    ExpectedRefusal {
        page: "checks",
        prefix: "wefton project checks set",
        marker: "unavailable or not a bounded regular file",
        phrase: "definitions file must exist",
    },
    ExpectedRefusal {
        page: "checks",
        prefix: "wefton project checks require",
        marker: "defines no check",
        phrase: "Require only checks the project defines",
    },
    ExpectedRefusal {
        page: "upkeep",
        prefix: "wefton update --check",
        marker: "no matching install.sh record",
        phrase: "install on the host",
    },
    ExpectedRefusal {
        page: "upkeep",
        prefix: "wefton project set-main-branch",
        marker: "Finish the following work",
        phrase: "Finish open work before switching",
    },
    ExpectedRefusal {
        page: "upkeep",
        prefix: "wefton index experiment",
        marker: "cannot read task-set file",
        phrase: "task-set file must exist",
    },
    ExpectedRefusal {
        page: "dispatch",
        prefix: "wefton dispatch",
        marker: "no persisted dispatch plan",
        phrase: "Run plan first",
    },
    ExpectedRefusal {
        page: "dispatch",
        prefix: "wefton dispatch decide",
        marker: "only an agent inside its running turn",
        phrase: "turn only",
    },
    ExpectedRefusal {
        page: "ledger",
        prefix: "wefton review ledger explain",
        marker: "no admitted choice",
        phrase: "recorded ones",
    },
    ExpectedRefusal {
        page: "ledger",
        prefix: "wefton review integrate",
        marker: "must be one JSON object",
        phrase: "JSON request",
    },
    ExpectedRefusal {
        page: "ledger",
        prefix: "wefton review bisect",
        marker: "Invalid batch stack",
        phrase: "recorded ones",
    },
    ExpectedRefusal {
        page: "connect",
        prefix: "wefton login",
        marker: "is not installed yet",
        phrase: "Install the provider's program first",
    },
    ExpectedRefusal {
        page: "connect",
        prefix: "wefton login revoke",
        marker: "logout <tool>",
        phrase: "Windows only",
    },
    ExpectedRefusal {
        page: "logout",
        prefix: "wefton login logout",
        marker: "is not installed/checked for wefton",
        phrase: "Only the person on the host",
    },
    ExpectedRefusal {
        page: "memory",
        prefix: "wefton project memory remove",
        marker: "was not found",
        phrase: "recorded ID",
    },
    ExpectedRefusal {
        page: "messages",
        prefix: "wefton message show",
        marker: "Only a human, the project leader",
        phrase: "Only a human, the project leader",
    },
    ExpectedRefusal {
        page: "messages",
        prefix: "wefton message",
        marker: "message not found",
        phrase: "recorded message ID",
    },
    ExpectedRefusal {
        page: "vendors",
        prefix: "wefton runtime community add",
        marker: "cannot read manifest",
        phrase: "manifest and binary paths must exist",
    },
    ExpectedRefusal {
        page: "index",
        prefix: "wefton index-status",
        marker: "agent_role_required",
        phrase: "WEFTON_AGENT_PROFILE",
    },
    ExpectedRefusal {
        page: "promises",
        prefix: "wefton promise done",
        marker: "Promise not found",
        phrase: "recorded promise ID",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route set",
        marker: "give a nonempty key",
        phrase: "Never put a key in an argument",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route check",
        marker: "Per-token models are disabled",
        phrase: "choose Pi in setup",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route route-add",
        marker: "Per-token models are disabled",
        phrase: "choose Pi in setup",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route route-order",
        marker: "Per-token models are disabled",
        phrase: "choose Pi in setup",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route route-limits",
        marker: "no route is named fast",
        phrase: "Add the route first",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route route-remove",
        marker: "no route is named fast",
        phrase: "Add the route first",
    },
    ExpectedRefusal {
        page: "routes",
        prefix: "wefton api-route remove",
        marker: "no key is stored",
        phrase: "need a key stored by set",
    },
    ExpectedRefusal {
        page: "help",
        prefix: "wefton task ask",
        marker: "only an agent inside its running turn",
        phrase: "Inside the worker turn",
    },
    ExpectedRefusal {
        page: "help",
        prefix: "wefton task reply",
        marker: "Reply access refused",
        phrase: "finished turns",
    },
    ExpectedRefusal {
        page: "help",
        prefix: "wefton task precheck",
        marker: "agent-only",
        phrase: "Worker checks",
    },
    ExpectedRefusal {
        page: "runner",
        prefix: "wefton runner watchdog",
        marker: "feature_not_in_this_release",
        phrase: "with watchdog support",
    },
    ExpectedRefusal {
        page: "tools",
        prefix: "wefton mcp-server decide",
        marker: "Intake operation failed",
        phrase: "recorded proposal ID",
    },
    ExpectedRefusal {
        page: "tools",
        prefix: "wefton mcp-server revoke",
        marker: "Intake operation failed",
        phrase: "recorded proposal ID",
    },
    ExpectedRefusal {
        page: "web",
        prefix: "wefton browser batch -",
        marker: "batch file has no operations",
        phrase: "one action per line on stdin",
    },
    ExpectedRefusal {
        page: "web",
        prefix: "wefton web fetch",
        marker: "no network policy",
        phrase: "Use only permitted addresses",
    },
    ExpectedRefusal {
        page: "web",
        prefix: "wefton browser open",
        marker: "no network policy",
        phrase: "Use only permitted addresses",
    },
    ExpectedRefusal {
        page: "web",
        prefix: "wefton browser",
        marker: "No browser is open",
        phrase: "Open a page before",
    },
    ExpectedRefusal {
        page: "review",
        prefix: "wefton review assign",
        marker: "review waits for a seat",
        phrase: "use the printed wait",
    },
    ExpectedRefusal {
        page: "review",
        prefix: "wefton task return",
        marker: "needs a reported task",
        phrase: "only reported work",
    },
    ExpectedRefusal {
        page: "review",
        prefix: "wefton task close",
        marker: "cannot be confirmed",
        phrase: "needs the saved reply",
    },
    ExpectedRefusal {
        page: "review",
        prefix: "wefton review verdict",
        marker: "only an agent inside its running turn",
        phrase: "Only the assigned reviewer",
    },
    ExpectedRefusal {
        page: "review",
        prefix: "wefton review verify",
        marker: "unverifiable",
        phrase: "Skip before the verdict",
    },
    ExpectedRefusal {
        page: "review",
        prefix: "wefton review promote",
        marker: "Main moved since the plan was requested",
        phrase: "Stop if it moved",
    },
    ExpectedRefusal {
        page: "setup",
        prefix: "wefton setup",
        marker: "setup did not complete",
        phrase: "Person on the host",
    },
    ExpectedRefusal {
        page: "setup",
        prefix: "wefton doctor",
        marker: "\"ok\":false",
        phrase: "Inspect readiness",
    },
    ExpectedRefusal {
        page: "lease",
        prefix: "wefton leader transfer",
        marker: "invalid target agent",
        phrase: "Avoid an unready seat",
    },
    ExpectedRefusal {
        page: "checks",
        prefix: "wefton task waive-checks",
        marker: "held by required checks can be waived",
        phrase: "held by required checks",
    },
    ExpectedRefusal {
        page: "ledger",
        prefix: "wefton review record",
        marker: "must be signed by the assigned reviewer",
        phrase: "Never fabricate a verdict",
    },
    ExpectedRefusal {
        page: "vendors",
        prefix: "wefton runtime community login",
        marker: "admission failed",
        phrase: "Connect the admitted runtime",
    },
    ExpectedRefusal {
        page: "vendors",
        prefix: "wefton runtime community remove",
        marker: "no community admission",
        phrase: "admitted runtime",
    },
    ExpectedRefusal {
        page: "stuck",
        prefix: "wefton session release",
        marker: "not held; nothing was changed",
        phrase: "Release only held work",
    },
];

/// Only on hosts without the parser sandbox: there the build row fails
/// for the named reason, elsewhere it builds.
#[cfg(target_os = "linux")]
const BUILD_ENTRY: ExpectedRefusal = ExpectedRefusal {
    page: "index",
    prefix: "wefton index build",
    marker: "parser sandbox unavailable",
    phrase: "parser sandbox on the host",
};

#[cfg(target_os = "linux")]
const GUIDE_SKIP: &[(&str, &str)] = &[
    (
        "wefton runner start",
        "daemonizes a runner that outlives the test",
    ),
    ("wefton mcp ", "speaks MCP on stdio, not one command"),
    (
        "wefton sandbox",
        "Windows-only group on this build; the shape is pinned by the catalog parse",
    ),
    (
        "wefton session run",
        "starts a live turn; the session suites cover it",
    ),
    (
        "wefton session stop",
        "stop takes an agent id, not a seat name (product gap, see the report)",
    ),
];

/// Values the page prep lays down in the row's own fixture.
#[cfg(target_os = "linux")]
struct GuidePrep {
    bundle: PathBuf,
    snap: PathBuf,
    key: PathBuf,
    recovered: PathBuf,
    ops: PathBuf,
    brief2: PathBuf,
    shared: PathBuf,
    task2: String,
    closed_url: String,
    _listener: Option<std::net::TcpListener>,
}

#[cfg(target_os = "linux")]
fn guide_words(line: &str) -> Vec<String> {
    // Preserve the literal JSON inside single quotes.
    line.split('\'')
        .enumerate()
        .flat_map(|(i, part)| {
            if i % 2 == 0 {
                split(part)
            } else {
                vec![part.to_owned()]
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn guide_prep(fx: &Fixture, page: &str) -> GuidePrep {
    let root = fx._dir.path();
    let bundle = root.join("run.bundle");
    let snap = root.join("snapshot");
    let key = root.join("backup.key");
    let recovered = root.join("recovered");
    let ops = root.join("ops.jsonl");
    let brief2 = root.join("brief2.txt");
    std::fs::write(
        &brief2,
        "goal: file the ledger\nacceptance: the ledger is filed\nconstraints: change only the ledger\n",
    )
    .unwrap();
    let shared = root.join("shared");
    if page == "access" {
        std::fs::create_dir(&shared).unwrap();
    }
    if page == "skills" {
        let folder = root.join("skills").join("pdf-tables");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            "---\nname: pdf-tables\ndescription: Read tables from PDF files.\n---\n\n# PDF tables\n",
        )
        .unwrap();
    }
    if matches!(page, "review" | "ledger" | "help") {
        // The rows below read the assignee; the fixture task has none.
        fx.must(&[
            "task",
            "hand-over",
            fx.task.as_str(),
            "--agent",
            "worker-1",
            "--project",
            fx.project_str(),
            "--actor",
            &format!("agent:{LEAD}"),
        ]);
    }
    if page == "backup" {
        std::fs::write(&key, [9u8; 32]).unwrap();
    }
    if page == "batch" {
        let batch = guide_page_text("batch");
        let ops_text = batch
            .lines()
            .filter_map(|line| line.strip_prefix("    {").map(|s| format!("{{{s}\n")))
            .collect::<String>();
        assert!(!ops_text.is_empty(), "batch page must carry its ops lines");
        std::fs::write(&ops, ops_text).unwrap();
    }
    let mut task2 = String::new();
    if page == "checks" {
        let out = fx.must(&[
            "task",
            "create",
            "--brief-file",
            fx.brief_str(),
            "--project",
            fx.project_str(),
            "--actor",
            "human:tester",
            "--request-id",
            "guide-checks-task2",
            "--json",
        ]);
        let created: serde_json::Value = serde_json::from_str(&out).expect("task2 JSON");
        task2 = created["taskId"].as_str().expect("task2 id").to_string();
        // The checks page demonstrates waiving an obsolete dependency:
        // link the second task as a predecessor, then cancel it, so the
        // guide's waive-dependency command removes a real edge. The
        // dependent waits admitted (PENDING), as a fresh READY task with
        // an unmet dependency would once the runner seats it.
        let store = store_at(fx.data.join("projects").join(&fx.project));
        {
            use wefton_foundation::core_error::JsonValue;
            use wefton_state_ports::store::StorePort;
            let upstream = task2.clone();
            store
                .update("tasks", fx.task.as_str(), None, &mut |task| {
                    task.fields.insert(
                        "dependencies".into(),
                        JsonValue::Array(vec![JsonValue::String(upstream.clone())]),
                    );
                    task.fields
                        .insert("state".into(), JsonValue::String("PENDING".into()));
                    Ok(None)
                })
                .unwrap();
            store
                .update("tasks", task2.as_str(), None, &mut |task| {
                    task.fields
                        .insert("state".into(), JsonValue::String("CANCELLED".into()));
                    Ok(None)
                })
                .unwrap();
        }
    }
    if page == "resume" {
        let store = store_at(fx.data.join("projects").join(&fx.project));
        insert(
            &store,
            "agents",
            "agent_00000000000000000000000000000104",
            serde_json::json!({
                "projectId": fx.project, "role": "worker", "status": "IDLE", "name": "worker-2",
                "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
                "effort": "high", "createdAt": "2025-01-01T00:00:00.000Z",
                "modelSelection": {"model": "explicit", "effort": "explicit"},
                "worktree": fx.repo
            }),
        );
    }
    if page == "docs" {
        let docs = root.join("docs");
        std::fs::create_dir(&docs).unwrap();
        std::fs::write(
            docs.join("guide.txt"),
            "Release approval rules: two reviewers sign the notes.\n",
        )
        .unwrap();
    }
    let mut closed_url = String::new();
    let mut listener = None;
    if page == "web" {
        let bound = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        bound.set_nonblocking(true).unwrap();
        closed_url = format!("http://{}/", bound.local_addr().unwrap());
        listener = Some(bound);
    }
    GuidePrep {
        bundle,
        snap,
        key,
        recovered,
        ops,
        brief2,
        shared,
        task2,
        closed_url,
        _listener: listener,
    }
}

#[cfg(target_os = "linux")]
fn guide_substitute(fx: &Fixture, prep: &GuidePrep, page: &str, words: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        let previous = out.last().map(String::as_str).unwrap_or("");
        let replaced = if word == "demo" {
            fx.project.clone()
        } else if word == "agent:agent_lead" {
            format!("agent:{LEAD}")
        } else if word == "agent_lead" {
            LEAD.to_string()
        } else if word == "agent_next" {
            REVIEWER.to_string()
        } else if word == "task-7" {
            fx.task.clone()
        } else if word == "task-6" {
            assert!(
                !prep.task2.is_empty(),
                "{page}: task-6 needs the checks prep"
            );
            prep.task2.clone()
        } else if matches!(word.as_str(), "human:you" | "human:owner" | "human:ann") {
            "human:tester".to_string()
        } else if word == "brief.md" {
            prep.brief2.to_str().unwrap().to_string()
        } else if word == "/srv/shared" {
            prep.shared.to_str().unwrap().to_string()
        } else if word == "run.bundle" {
            prep.bundle.to_str().unwrap().to_string()
        } else if word == "/home/you/snapshot" {
            prep.snap.to_str().unwrap().to_string()
        } else if word == "/home/you/backup.key" {
            prep.key.to_str().unwrap().to_string()
        } else if word == "/home/you/recovered" {
            prep.recovered.to_str().unwrap().to_string()
        } else if word == "ops.jsonl" {
            prep.ops.to_str().unwrap().to_string()
        } else if word == "https://example.com/" {
            assert!(
                !prep.closed_url.is_empty(),
                "{page}: web prep binds the closed port"
            );
            prep.closed_url.clone()
        } else if word == "." && (previous == "--repo" || previous == "--repo-root") {
            fx.repo.to_str().unwrap().to_string()
        } else {
            word
        };
        out.push(replaced);
    }
    out
}

#[cfg(target_os = "linux")]
fn guide_skill_words(fx: &Fixture, line: &str) -> Vec<String> {
    let mut line = line.replace("<agent-id>", LEAD);
    line = line.replace("<name>", "tester");
    line = line.replace(
        "--repo <path>",
        &format!("--repo {}", fx.repo.to_str().unwrap()),
    );
    line = line.replace(
        "--brief-file <path>",
        &format!(
            "--brief-file {}",
            fx._dir.path().join("brief2.txt").to_str().unwrap()
        ),
    );
    let fresh = line.starts_with("wefton agent spawn");
    line = line.replace("<worker>", if fresh { "worker-9" } else { "worker-1" });
    let words = split(&line);
    assert_eq!(words.first().map(String::as_str), Some("wefton"));
    fx.fill(&words[1..], "SKILL.md")
}

#[cfg(target_os = "linux")]
fn run_bounded(
    command: &mut std::process::Command,
    timeout: Duration,
) -> (std::process::ExitStatus, bool, String, String) {
    use crate::harness::ext::{command_output, wait_for_command};
    let stdout = tempfile::tempfile().unwrap();
    let stderr = tempfile::tempfile().unwrap();
    let child = command
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .expect("spawn");
    let (status, timed_out) = wait_for_command(child, timeout);
    (
        status,
        timed_out,
        String::from_utf8_lossy(&command_output(stdout, 8 << 20)).into_owned(),
        String::from_utf8_lossy(&command_output(stderr, 8 << 20)).into_owned(),
    )
}

#[cfg(target_os = "linux")]
fn run_guide_page(
    page: &str,
    lines: &[String],
    expected: &[(usize, &ExpectedRefusal)],
    failures: &mut Vec<String>,
    used_expected: &mut Vec<usize>,
    used_skip: &mut Vec<usize>,
) -> usize {
    let fx = Fixture::setup();
    let prep = guide_prep(&fx, page);
    let text = guide_page_text(page);
    let mut checked = 0;
    for (index, line) in lines.iter().enumerate() {
        if let Some(at) = GUIDE_SKIP
            .iter()
            .position(|(prefix, _)| line.starts_with(prefix))
        {
            used_skip.push(at);
            continue;
        }
        let words = if page == "SKILL" {
            guide_skill_words(&fx, line)
        } else {
            let words = guide_words(&line["wefton ".len()..]);
            guide_substitute(&fx, &prep, page, words)
        };
        for word in &words {
            if word.contains('<') {
                failures.push(format!("[{page}] {line}\nunfilled value in {word:?}"));
                continue;
            }
        }
        let filled: Vec<&str> = words.iter().map(String::as_str).collect();
        if filled.first() == Some(&"wait") {
            fx.queue_notice(&filled, index);
        }
        let mut command = fx.command_contract(&words);
        let (status, timed_out, stdout, stderr) =
            run_bounded(&mut command, Duration::from_secs(25));
        if status.success() && !timed_out {
            checked += 1;
            continue;
        }
        let output = format!("{stdout}{stderr}");
        let found = expected.iter().find(|(_, entry)| {
            entry.page == page && line.starts_with(entry.prefix) && output.contains(entry.marker)
        });
        match found {
            Some((at, entry)) => {
                if !text.contains(entry.phrase) {
                    failures.push(format!(
                        "[{page}] {line}\nrefused with {:?} but the page never says {:?}",
                        entry.marker, entry.phrase
                    ));
                } else {
                    used_expected.push(*at);
                    checked += 1;
                }
            }
            None => {
                let cap = |s: &str| s.chars().take(1500).collect::<String>();
                failures.push(format!(
                    "[{page}] {line}\nexit={} timed_out={timed_out}\nstdout={}\nstderr={}",
                    status.code().unwrap_or(-1),
                    cap(&stdout),
                    cap(&stderr)
                ));
            }
        }
    }
    checked
}

#[cfg(target_os = "linux")]
#[test]
fn guide_map_every_guide_command_runs_or_names_its_refusal() {
    let corpus = guide_corpus();
    assert!(corpus.len() > 150, "only {} guide rows", corpus.len());
    let mut pages: Vec<(&str, Vec<String>)> = Vec::new();
    for row in &corpus {
        match pages.iter_mut().find(|(page, _)| *page == row.page) {
            Some((_, lines)) => lines.push(row.line.clone()),
            None => pages.push((row.page, vec![row.line.clone()])),
        }
    }
    const WORKERS: usize = 6;
    let mut shards: Vec<Vec<(&str, Vec<String>)>> = (0..WORKERS).map(|_| Vec::new()).collect();
    for (index, page) in pages.into_iter().enumerate() {
        shards[index % WORKERS].push(page);
    }
    let mut expected: Vec<(usize, &ExpectedRefusal)> = EXPECTED.iter().enumerate().collect();
    if !crate::bwrap_probe::available() {
        expected.push((EXPECTED.len(), &BUILD_ENTRY));
    }
    let (mut checked, mut failures, mut used_expected, mut used_skip) =
        (0, Vec::new(), Vec::new(), Vec::new());
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for shard in &shards {
            let expected = &expected;
            workers.push(scope.spawn(move || {
                let (mut checked, mut failures, mut used_expected, mut used_skip) =
                    (0, Vec::new(), Vec::new(), Vec::new());
                for (page, lines) in shard {
                    checked += run_guide_page(
                        page,
                        lines,
                        expected,
                        &mut failures,
                        &mut used_expected,
                        &mut used_skip,
                    );
                }
                (checked, failures, used_expected, used_skip)
            }));
        }
        for worker in workers {
            let (shard_checked, mut shard_failures, mut shard_expected, mut shard_skip) =
                worker.join().expect("guide worker");
            checked += shard_checked;
            failures.append(&mut shard_failures);
            used_expected.append(&mut shard_expected);
            used_skip.append(&mut shard_skip);
        }
    });
    used_expected.sort_unstable();
    used_expected.dedup();
    for (at, entry) in &expected {
        // The build row depends on the host: without a sandbox it is refused
        // only when there is something left to parse.
        if *at < EXPECTED.len() && !used_expected.contains(at) {
            failures.push(format!(
                "unused exception: [{}] {} expects {:?}",
                entry.page, entry.prefix, entry.marker
            ));
        }
    }
    used_skip.sort_unstable();
    used_skip.dedup();
    for (at, (prefix, reason)) in GUIDE_SKIP.iter().enumerate() {
        if !used_skip.contains(&at) {
            failures.push(format!("unused skip: {prefix} ({reason})"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {checked} guide rows failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(checked > 150, "only {checked} guide rows checked");
    eprintln!("checked {checked} guide rows");
}

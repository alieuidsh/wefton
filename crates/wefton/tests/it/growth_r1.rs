//! Growth r1 proofs: after a year of use, wefton stops growing.
//!
//! Each test seeds like the audit did (authentic rows plus real files in a
//! real data folder and a real git repository) and then drives the real
//! `wefton` command at the seeded folder: the prune passes that no longer
//! deadlock past 1,024 entries, the dispatch packs of ended turns, the
//! merged integration branches, and the audit-index write-ahead log.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

use wefton_cli::compose::{ServiceSet, compose};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

mod worktree_tasks;

const PROJECT: &str = "project_61000000000000000000000000000001";
const DAY: Duration = Duration::from_secs(86_400);

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

struct Fixture {
    _temp: tempfile::TempDir,
    data: PathBuf,
    repo: PathBuf,
    now: SystemTime,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let data = root.join("data");
        let repo = root.join("repo");
        std::fs::create_dir_all(data.join("locks")).unwrap();
        std::fs::create_dir_all(data.join("budget")).unwrap();
        std::fs::create_dir_all(data.join("projects")).unwrap();
        std::fs::write(
            data.join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .unwrap();
        Self::git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("one"), "one").unwrap();
        Self::git(&repo, &["add", "one"]);
        Self::git(&repo, &["commit", "-qm", "one"]);
        let now = SystemTime::now();
        let fixture = Self {
            _temp: temp,
            data,
            repo,
            now,
        };
        fixture.with_compose(|services| {
            let inputs = services.state_inputs().unwrap();
            let state = &inputs.state;
            let policy = JsonValue::Object(BTreeMap::from([(
                "limits".into(),
                JsonValue::Object(BTreeMap::from([(
                    "retention".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("run_log_days".into(), number(2)),
                        ("reports_days".into(), number(30)),
                        ("reports_max_mb".into(), number(1)),
                    ])),
                )])),
            )]));
            state
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: PROJECT.into(),
                        fields: BTreeMap::from([
                            ("name".into(), text(PROJECT)),
                            ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                            ("repo".into(), text(fixture.repo.to_str().unwrap())),
                            ("policy".into(), policy),
                        ]),
                    },
                )
                .unwrap();
        });
        fixture
    }

    fn git(repo: &Path, args: &[&str]) {
        if matches!(
            repo.file_name().and_then(|name| name.to_str()),
            Some("repo")
        ) && !repo.exists()
        {
            std::fs::create_dir_all(repo).unwrap();
        }
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "growth")
            .env("GIT_AUTHOR_EMAIL", "growth@test.invalid")
            .env("GIT_COMMITTER_NAME", "growth")
            .env("GIT_COMMITTER_EMAIL", "growth@test.invalid")
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn git_out(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn context(&self) -> GlobalContext {
        GlobalContext {
            data_dir: self.data.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    fn with_compose(&self, seed: impl FnOnce(&ServiceSet)) {
        let context = self.context();
        let services = compose(&wefton::n01_service_factories(), &context, None)
            .unwrap_or_else(|error| panic!("production compose failed: {:?}", error.cause));
        seed(&services);
    }

    fn wefton(&self, args: &[&str]) -> Output {
        let exe = std::env::var("CARGO_BIN_EXE_wefton").unwrap();
        wefton_testkit::wefton_command_from(exe)
            .args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .output()
            .unwrap()
    }

    fn maintenance(&self, args: &[&str]) -> Output {
        let mut full = vec!["maintenance"];
        full.extend(args.iter().copied());
        full.extend(["--project", PROJECT, "--actor", "human:test"]);
        self.wefton(&full)
    }

    fn maintenance_ok(&self, args: &[&str]) {
        let out = self.maintenance(args);
        assert!(
            out.status.success(),
            "maintenance {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn write_aged(&self, relative: &str, bytes: &[u8], age_days: u32) -> PathBuf {
        let path = self.data.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(self.now - DAY * age_days).unwrap();
        path
    }

    /// One old run-log pair (`.log` plus its `.json` evidence sidecar).
    fn run_pair(&self, stem: &str, agent: &str, age_days: u32) {
        let log = format!("runs/{stem}.log");
        self.write_aged(&log, b"recorded output", age_days);
        let sidecar = serde_json::to_vec(&serde_json::json!({
            "projectId": PROJECT,
            "agentId": agent,
            "state": "done",
        }))
        .unwrap();
        self.write_aged(&format!("runs/{stem}.json"), &sidecar, age_days);
    }

    /// One dispatch pack (the three files a dispatch writes per agent).
    fn pack(&self, agent: &str, age_days: u32) {
        for name in ["pack.md", "brief.md", "rules.md"] {
            self.write_aged(
                &format!("dispatch-packs/{PROJECT}/{agent}/{name}"),
                b"pack",
                age_days,
            );
        }
    }

    fn count_dir(&self, relative: &str) -> usize {
        let dir = self.data.join(relative);
        let mut count = 0;
        let mut stack = vec![dir];
        while let Some(dir) = stack.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    count += 1;
                }
            }
        }
        count
    }
}

fn agent_id(index: u32) -> String {
    format!("agent_{index:032x}")
}

fn batch_id(index: u32) -> String {
    format!("batch_{index:016x}")
}

/// The audit's 1,040-files case: 520 old pairs in `runs/` used to abort the
/// whole pass with `retention_scan_limit` and zero removed, forever. Now
/// the passes converge: the `.log` files go first, their orphaned `.json`
/// sidecars on the next pass, and young files stay.
#[test]
fn growth_1040_old_run_files_converge_through_maintenance() {
    let fixture = Fixture::new();
    let agent = agent_id(1);
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.clone(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("status".into(), text("IDLE")),
                        ("role".into(), text("worker")),
                    ]),
                },
            )
            .unwrap();
    });
    for index in 0..520 {
        fixture.run_pair(&format!("old-{index:04}"), &agent, 90);
    }
    fixture.run_pair("young", &agent, 0);
    assert_eq!(fixture.count_dir("runs"), 521 * 2);

    for _ in 0..6 {
        fixture.maintenance_ok(&["--only", "prune"]);
        if fixture.count_dir("runs") == 522 {
            break;
        }
    }
    // The 520 old logs go; their evidence sidecars stay by design (never
    // eligible), plus the young pair.
    assert_eq!(fixture.count_dir("runs"), 522);
    assert!(!fixture.data.join("runs/old-0000.log").exists());
    assert!(fixture.data.join("runs/old-0000.json").exists());
    assert!(fixture.data.join("runs/young.log").exists());
    assert!(fixture.data.join("runs/young.json").exists());
}

/// Dispatch packs of ended turns go after the same days as the run logs;
/// packs a seat, a busy agent, an open task, youth, or a foreign file still
/// needs all stay.
#[test]
fn growth_dispatch_packs_of_ended_turns_go_and_needed_ones_stay() {
    let fixture = Fixture::new();
    let ended = agent_id(11);
    let busy_seat = agent_id(12);
    let busy_status = agent_id(13);
    let open_task = agent_id(14);
    let young = agent_id(15);
    let foreign = agent_id(16);
    let gone_agent = agent_id(17);
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        let store = state.project_store(PROJECT).unwrap();
        for (agent, status) in [
            (&ended, "IDLE"),
            (&busy_seat, "IDLE"),
            (&busy_status, "BUSY"),
            (&open_task, "IDLE"),
            (&young, "IDLE"),
            (&foreign, "IDLE"),
        ] {
            store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: agent.clone(),
                        fields: BTreeMap::from([
                            ("projectId".into(), text(PROJECT)),
                            ("status".into(), text(status)),
                            ("role".into(), text("worker")),
                        ]),
                    },
                )
                .unwrap();
        }
        store
            .insert(
                "runs",
                &InsertRecord {
                    id: "growth-dispatch-seat".into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("agentId".into(), text(&busy_seat)),
                        ("status".into(), text("running")),
                    ]),
                },
            )
            .unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "growth-dispatch-task".into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("assignee".into(), text(&open_task)),
                        ("state".into(), text("IN_PROGRESS")),
                    ]),
                },
            )
            .unwrap();
    });
    for agent in [
        &ended,
        &busy_seat,
        &busy_status,
        &open_task,
        &foreign,
        &gone_agent,
    ] {
        fixture.pack(agent, 90);
    }
    fixture.pack(&young, 0);
    std::fs::write(
        fixture
            .data
            .join(format!("dispatch-packs/{PROJECT}/{foreign}/mine.txt")),
        b"not ours",
    )
    .unwrap();

    fixture.maintenance_ok(&["--only", "prune"]);

    for gone in [&ended, &gone_agent] {
        assert!(
            !fixture
                .data
                .join(format!("dispatch-packs/{PROJECT}/{gone}"))
                .exists(),
            "ended pack goes: {gone}"
        );
    }
    for kept in [&busy_seat, &busy_status, &open_task, &young, &foreign] {
        assert!(
            fixture
                .data
                .join(format!("dispatch-packs/{PROJECT}/{kept}/pack.md"))
                .exists(),
            "needed pack stays: {kept}"
        );
    }
}

/// Merged integration branches go when wefton's own record says it made
/// them, with the old value given. Branches of the person, ones that moved,
/// ones off main, ones still publishing, and ones checked out all stay.
#[test]
fn growth_merged_integration_branches_go_and_all_others_stay() {
    let fixture = Fixture::new();
    let tip = fixture.git_out(&["rev-parse", "HEAD"]).trim().to_string();
    let merged = batch_id(1);
    let moved = batch_id(2);
    let off_main = batch_id(3);
    let publishing = batch_id(4);
    let checked_out = batch_id(5);
    for (batch, oid) in [
        (&merged, &tip),
        (&moved, &tip),
        (&off_main, &tip),
        (&publishing, &tip),
        (&checked_out, &tip),
    ] {
        fixture.git_out(&[
            "update-ref",
            &format!("refs/heads/integration/{batch}"),
            oid,
        ]);
    }
    // The moved branch no longer points at its promoted tip.
    Fixture::git(
        &fixture.repo,
        &["commit", "-q", "--allow-empty", "-m", "drift"],
    );
    let drifted = fixture.git_out(&["rev-parse", "HEAD"]).trim().to_string();
    fixture.git_out(&[
        "update-ref",
        &format!("refs/heads/integration/{moved}"),
        &drifted,
    ]);
    // The off-main branch points at a commit main does not contain.
    Fixture::git(&fixture.repo, &["checkout", "-q", "-b", "side"]);
    Fixture::git(
        &fixture.repo,
        &["commit", "-q", "--allow-empty", "-m", "side"],
    );
    let side = fixture.git_out(&["rev-parse", "HEAD"]).trim().to_string();
    Fixture::git(&fixture.repo, &["checkout", "-q", "main"]);
    fixture.git_out(&[
        "update-ref",
        &format!("refs/heads/integration/{off_main}"),
        &side,
    ]);
    // A branch of the person, and a decoy that almost matches our form.
    fixture.git_out(&["update-ref", "refs/heads/my-feature", &tip]);
    fixture.git_out(&[
        "update-ref",
        "refs/heads/integration/batch_0123456789ABCDEF",
        &tip,
    ]);
    // One merged branch stays checked out in a linked worktree: kept.
    let linked_branch = fixture.repo.parent().unwrap().join("linked-branch");
    Fixture::git(
        &fixture.repo,
        &[
            "worktree",
            "add",
            linked_branch.to_str().unwrap(),
            &format!("integration/{checked_out}"),
        ],
    );
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        let store = state.project_store(PROJECT).unwrap();
        for (batch, state_name, stacked) in [
            (&merged, "promoted", tip.as_str()),
            (&moved, "promoted", tip.as_str()),
            (&off_main, "promoted", side.as_str()),
            (&publishing, "publishing", tip.as_str()),
            (&checked_out, "promoted", tip.as_str()),
        ] {
            store
                .insert(
                    "integration-batches",
                    &InsertRecord {
                        id: batch.clone(),
                        fields: BTreeMap::from([
                            (
                                "integrationRef".into(),
                                text(&format!("refs/heads/integration/{batch}")),
                            ),
                            ("state".into(), text(state_name)),
                            ("stackedTip".into(), text(stacked)),
                        ]),
                    },
                )
                .unwrap();
        }
    });

    fixture.maintenance_ok(&["--only", "integration-branches"]);

    let refs = fixture.git_out(&["for-each-ref", "--format=%(refname)", "refs/heads/"]);
    assert!(
        !refs.contains(&format!("refs/heads/integration/{merged}")),
        "merged branch goes: {refs}"
    );
    for stays in [
        format!("refs/heads/integration/{moved}"),
        format!("refs/heads/integration/{off_main}"),
        format!("refs/heads/integration/{publishing}"),
        format!("refs/heads/integration/{checked_out}"),
        "refs/heads/my-feature".to_string(),
        "refs/heads/integration/batch_0123456789ABCDEF".to_string(),
    ] {
        assert!(refs.contains(&stays), "branch stays: {stays} in {refs}");
    }
    // The moved branch still points at its drifted tip: never touched.
    let moved_oid = fixture.git_out(&["rev-parse", &format!("refs/heads/integration/{moved}")]);
    assert_eq!(moved_oid.trim(), drifted);
}

#[test]
fn growth_branch_cleanup_preserves_main_and_symbolic_batch_refs() {
    let fixture = Fixture::new();
    let tip = fixture.git_out(&["rev-parse", "HEAD"]);
    let tip = tip.trim();
    let [alias, main, stale] =
        [1, 2, 3].map(|id| format!("refs/heads/integration/{}", batch_id(id)));
    fixture.git_out(&["symbolic-ref", &alias, "refs/heads/main"]);
    fixture.git_out(&["update-ref", &main, tip]);
    fixture.git_out(&["update-ref", &stale, tip]);
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert("mainRef".into(), text(&main));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let store = state.project_store(PROJECT).unwrap();
        for reference in [&alias, &main, &stale] {
            store
                .insert(
                    "integration-batches",
                    &InsertRecord {
                        id: reference.rsplit('/').next().unwrap().into(),
                        fields: BTreeMap::from([
                            ("integrationRef".into(), text(reference)),
                            ("state".into(), text("promoted")),
                            ("stackedTip".into(), text(tip)),
                        ]),
                    },
                )
                .unwrap();
        }
    });
    let preview = fixture.maintenance(&["--only", "integration-branches", "--dry-run"]);
    assert!(preview.status.success());
    fixture.maintenance_ok(&["--only", "integration-branches"]);
    assert_eq!(fixture.git_out(&["rev-parse", "HEAD"]).trim(), tip);
    assert_eq!(fixture.git_out(&["rev-parse", &main]).trim(), tip);
    assert_eq!(
        fixture.git_out(&["symbolic-ref", &alias]).trim(),
        "refs/heads/main"
    );
    let refs = fixture.git_out(&["for-each-ref", "--format=%(refname)"]);
    assert!(!refs.lines().any(|name| name == stale));
    let result: serde_json::Value =
        serde_json::from_slice(preview.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(result["removedRefs"], serde_json::json!([stale]));
}

/// The storage pass folds `audit-index.db-wal` back into the index, so the
/// sidecar stops growing with every command.
#[test]
fn growth_storage_pass_checkpoints_the_audit_index_wal() {
    let fixture = Fixture::new();
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        for _ in 0..2000 {
            let event = wefton_state_ports::audit::sanitize_audit_event(
                "human:test",
                "growth.checkpoint.seed",
                &JsonValue::Object(BTreeMap::from([("projectId".into(), text(PROJECT))])),
                &JsonValue::Null,
                &JsonValue::Object(BTreeMap::from([
                    ("gate".into(), text("GROWTH")),
                    ("pad".into(), text(&"x".repeat(1024))),
                ])),
                &wefton_foundation::redact::held_value_registry(),
            )
            .unwrap();
            state.audit().append(&event, &mut |_| {}).unwrap();
        }
    });
    let wal = fixture.data.join("audit-index.db-wal");
    let before = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
    assert!(
        before > 64 * 1024,
        "the seed grows a WAL worth checkpointing: {before}"
    );

    fixture.maintenance_ok(&["--only", "storage"]);

    let after = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
    assert!(
        after < before / 4,
        "the pass folds the WAL back: {before} -> {after}"
    );
}

/// A year in fast motion, prune side: 365 days of ten tasks a day, then
/// the prune passes run to convergence. Before, the audit showed the
/// prune deadlock at 1,040 files and ~7,300 dispatch files a year with no
/// remover. After: the old logs go, every old task keeps just its small
/// evidence sidecar, and only young packs stay. (Split from the branch
/// year below so each half fits a loaded host; together they seed the
/// same year.)
#[test]
fn growth_year_runs_and_packs_converge_through_prune() {
    let fixture = Fixture::new();
    const DAYS: u32 = 365;
    const TASKS_PER_DAY: u32 = 10;
    const TASKS: u32 = DAYS * TASKS_PER_DAY;
    // One agent row serves every sidecar; the packs each name their task.
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        let store = state.project_store(PROJECT).unwrap();
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: agent_id(0),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("status".into(), text("IDLE")),
                        ("role".into(), text("worker")),
                    ]),
                },
            )
            .unwrap();
    });
    for task in 0..TASKS {
        let age = task / TASKS_PER_DAY;
        fixture.run_pair(&format!("task-{task:05}"), &agent_id(0), age);
        fixture.pack(&agent_id(100_000 + task), age);
    }
    assert_eq!(fixture.count_dir("runs"), TASKS as usize * 2);
    assert_eq!(fixture.count_dir("dispatch-packs"), TASKS as usize * 3);

    // Prune passes converge (dispatch goes 512 folders a pass). Old logs
    // go; their evidence sidecars stay by design, plus the young pairs.
    let young = (2 * TASKS_PER_DAY) as usize;
    // Every task keeps its evidence sidecar; only young logs stay too.
    let steady_runs = TASKS as usize + young;
    for _ in 0..12 {
        fixture.maintenance_ok(&["--only", "prune"]);
        if fixture.count_dir("runs") == steady_runs
            && fixture.count_dir("dispatch-packs") == 3 * (2 * TASKS_PER_DAY) as usize
        {
            break;
        }
    }
    // Only the last two days (the run-log window) stay as pairs; every old
    // task keeps just its small evidence sidecar.
    assert_eq!(fixture.count_dir("runs"), steady_runs);
    // task-03649 is the oldest (age 364 days); task-00000 is the youngest.
    assert!(!fixture.data.join("runs/task-03649.log").exists());
    assert!(fixture.data.join("runs/task-03649.json").exists());
    assert_eq!(
        fixture.count_dir("dispatch-packs"),
        3 * young,
        "only young packs stay"
    );
}

/// A year in fast motion, branch side: a promoted, merged batch per day
/// for 365 days, then the branch passes remove every leftover. (The
/// storage side of the year is `growth_storage_pass_checkpoints_the_...`
/// above: each storage pass folds the WAL back.)
#[test]
fn growth_year_branches_converge_through_branch_passes() {
    let fixture = Fixture::new();
    const DAYS: u32 = 365;
    // A promoted, merged batch per day, created with one git call.
    let tip = fixture.git_out(&["rev-parse", "HEAD"]).trim().to_string();
    {
        use std::io::Write;
        let mut input = String::new();
        for day in 0..DAYS {
            input.push_str(&format!(
                "create refs/heads/integration/{} {tip}\n",
                batch_id(day)
            ));
        }
        let mut child = Command::new("git")
            .arg("-C")
            .arg(&fixture.repo)
            .args(["update-ref", "--stdin"])
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "branches: {out:?}");
    }
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        let store = state.project_store(PROJECT).unwrap();
        for day in 0..DAYS {
            let batch = batch_id(day);
            store
                .insert(
                    "integration-batches",
                    &InsertRecord {
                        id: batch.clone(),
                        fields: BTreeMap::from([
                            (
                                "integrationRef".into(),
                                text(&format!("refs/heads/integration/{batch}")),
                            ),
                            ("state".into(), text("promoted")),
                            ("stackedTip".into(), text(&tip)),
                        ]),
                    },
                )
                .unwrap();
        }
    });

    // Branch passes converge (256 a pass).
    for _ in 0..4 {
        fixture.maintenance_ok(&["--only", "integration-branches"]);
        let refs = fixture.git_out(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/integration/",
        ]);
        if refs.trim().is_empty() {
            break;
        }
    }
    let refs = fixture.git_out(&[
        "for-each-ref",
        "--format=%(refname)",
        "refs/heads/integration/",
    ]);
    assert!(
        refs.trim().is_empty(),
        "every merged batch branch goes: {refs}"
    );
}

/// A kill in the middle of a prune pass loses nothing and counts nothing
/// twice: the next passes converge to the same state.
#[test]
fn growth_kill_in_the_middle_of_prune_resumes_to_convergence() {
    let fixture = Fixture::new();
    let agent = agent_id(21);
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.clone(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("status".into(), text("IDLE")),
                        ("role".into(), text("worker")),
                    ]),
                },
            )
            .unwrap();
    });
    for index in 0..600 {
        fixture.run_pair(&format!("kill-{index:04}"), &agent, 90);
        fixture.pack(&agent_id(200_000 + index), 90);
    }

    kill_mid_maintenance(&fixture, &["--only", "prune"]);

    // Locks the kill orphaned expire on their own; poll until the reruns
    // converge instead of sleeping a fixed span.
    let deadline = std::time::Instant::now() + Duration::from_secs(240);
    loop {
        fixture.maintenance_ok(&["--only", "prune"]);
        if fixture.count_dir("runs") == 600 && fixture.count_dir("dispatch-packs") == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "prune converges after the kill"
        );
        std::thread::sleep(Duration::from_secs(2));
    }
    // Old logs and packs go; the 600 evidence sidecars stay by design.
    assert_eq!(fixture.count_dir("runs"), 600);
    assert!(!fixture.data.join("runs/kill-0000.log").exists());
    assert!(fixture.data.join("runs/kill-0000.json").exists());
    assert_eq!(fixture.count_dir("dispatch-packs"), 0);
}

/// A kill in the middle of a storage pass is equally safe to rerun.
#[test]
fn growth_kill_in_the_middle_of_storage_resumes_to_convergence() {
    let fixture = Fixture::new();
    fixture.with_compose(|services| {
        let inputs = services.state_inputs().unwrap();
        let state = &inputs.state;
        let store = state.project_store(PROJECT).unwrap();
        for index in 0..500 {
            store
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: format!("growth-kill-task-{index:04}"),
                        fields: BTreeMap::from([
                            ("projectId".into(), text(PROJECT)),
                            ("state".into(), text("DONE")),
                            ("completedAt".into(), text("2026-01-01T00:00:00.000Z")),
                        ]),
                    },
                )
                .unwrap();
        }
    });

    kill_mid_maintenance(&fixture, &["--only", "storage"]);

    fixture.maintenance_ok(&["--only", "storage"]);
    std::thread::sleep(Duration::from_secs(2));
    fixture.maintenance_ok(&["--only", "storage"]);
}

/// Start a real maintenance command, kill it mid-run, and return. The kill
/// may land anywhere (even after the work finished); the rerun afterwards
/// must always converge, which is what the callers assert.
fn kill_mid_maintenance(fixture: &Fixture, args: &[&str]) {
    let exe = std::env::var("CARGO_BIN_EXE_wefton").unwrap();
    let mut full = vec!["maintenance"];
    full.extend(args.iter().copied());
    full.extend(["--project", PROJECT, "--actor", "human:test"]);
    let mut child = wefton_testkit::wefton_command_from(exe)
        .args(&full)
        .arg("--data-dir")
        .arg(&fixture.data)
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    // Only the child this test started; Child::kill targets exactly it.
    assert!(child.id() > 1);
    let _ = child.kill();
    let _ = child.wait();
}

fn runner_pass(fixture: &Fixture) -> Output {
    fixture.wefton(&[
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ])
}

#[test]
fn growth_runner_pages_past_a_hundred_thousand_retained_names_and_leaves_manual_work() {
    let fixture = Fixture::new();
    eprintln!(
        "runner maintenance program {}",
        std::env::var("CARGO_BIN_EXE_wefton").unwrap()
    );
    let agent = agent_id(1);
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.clone(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text("worker")),
                        ("status".into(), text("IDLE")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
    fixture.pack(&agent, 90);
    let report = fixture.write_aged(
        &format!("reports/{PROJECT}/old.md"),
        &vec![b'r'; 1_100_000],
        90,
    );
    fixture.run_pair("personal", &agent, 90);
    let runs = fixture.data.join("runs");
    for n in 0..100_000 {
        std::fs::File::create_new(runs.join(format!("a{n:06}.json"))).unwrap();
    }
    // Equal ages exercise tie handling. The cursor assertion below does
    // not depend on the order in which the filesystem returns names.
    for n in 1..=20 {
        fixture.run_pair(&format!("run_{n:032x}"), &agent, 90);
    }
    let temp = fixture.write_aged("temp/tmp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.tmp", b"old", 90);
    let sidecar = std::fs::read(runs.join("personal.json")).unwrap();
    std::fs::write(temp.with_extension("json"), &sidecar).unwrap();
    let mine = fixture.write_aged("temp/notes.tmp", b"mine", 90);
    std::fs::write(mine.with_extension("json"), &sidecar).unwrap();
    let reply = fixture.write_aged(
        "replies/run_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.reply",
        b"reply",
        90,
    );
    std::fs::write(reply.with_extension("json"), sidecar).unwrap();
    for pass in 0..3 {
        let out = runner_pass(&fixture);
        assert!(out.status.success(), "{out:?}");
        assert!(!temp.exists(), "the temp source must get its own turn");
        fixture.with_compose(|services| {
            let state = &services.state_inputs().unwrap().state;
            let store = state.project_store(PROJECT).unwrap();
            if pass == 0 {
                let cursor = store.get("retention-cursors", "runs").unwrap().unwrap();
                assert_ne!(cursor.fields["after"], number(0));
            }
            store
                .update("runner-maintenance", PROJECT, None, &mut |row| {
                    assert!(row.fields.contains_key("last_ok"), "{row:?}");
                    if pass < 2 {
                        row.fields.insert("last_ok".into(), number(0));
                    }
                    Ok(None)
                })
                .unwrap();
        });
    }
    for n in 1..=20 {
        assert!(!runs.join(format!("run_{n:032x}.log")).exists());
        assert!(runs.join(format!("run_{n:032x}.json")).exists());
    }
    assert_eq!(fixture.count_dir("runs"), 100_022);
    for file in [
        runs.join("personal.log"),
        temp.with_extension("json"),
        mine,
        reply,
        report,
        fixture
            .data
            .join(format!("dispatch-packs/{PROJECT}/{agent}/pack.md")),
    ] {
        assert!(file.exists(), "runner touched {file:?}");
    }
}

#[test]
fn growth_runner_bad_cursor_keeps_data_and_leaves_retry_due() {
    let fixture = Fixture::new();
    let agent = agent_id(1);
    fixture.run_pair("run_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", &agent, 90);
    fixture.with_compose(|services| {
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        store
            .insert(
                "retention-cursors",
                &InsertRecord {
                    id: "runs".into(),
                    fields: [("after".into(), text("broken"))].into(),
                },
            )
            .unwrap();
    });
    let out = runner_pass(&fixture);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.matches("retention_cursor_invalid").count(),
        1,
        "{out:?}"
    );
    assert_eq!(fixture.count_dir("runs"), 2);
    fixture.with_compose(|services| {
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let timer = store.get("runner-maintenance", PROJECT).unwrap().unwrap();
        assert!(!timer.fields.contains_key("last_ok"));
        assert!(timer.fields.contains_key("retry_at"));
    });
}

#[test]
fn growth_manual_pack_recovery_finishes_only_its_private_identity() {
    let fixture = Fixture::new();
    let agent = agent_id(2);
    fixture.pack(&agent, 90);
    let pack = fixture
        .data
        .join(format!("dispatch-packs/{PROJECT}/{agent}"));
    let id = "removal_aa111111111111111111111111111111";
    let stage = fixture.data.join(format!(".wefton-removing-{id}"));
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        let pin = state.filesystem().checked_path(&pack, false).unwrap();
        let identity = pin.identity().unwrap();
        pin.close().unwrap();
        let birth = identity
            .birth_time
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "retention-removal",
                &InsertRecord {
                    id: "manual".into(),
                    fields: [
                        ("removalId".into(), text(id)),
                        ("device".into(), number(identity.device)),
                        ("inode".into(), number(identity.inode)),
                        ("seconds".into(), number(birth.as_secs())),
                        ("nanos".into(), number(birth.subsec_nanos().into())),
                        ("directory".into(), JsonValue::Bool(true)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
    std::fs::rename(&pack, &stage).unwrap();
    std::fs::remove_file(stage.join("pack.md")).unwrap();
    fixture.pack(&agent, 0);
    let decoy = fixture.write_aged(
        ".wefton-removing-removal_eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee/pack.md",
        b"foreign",
        90,
    );
    fixture.maintenance_ok(&["--only", "prune", "--dry-run"]);
    assert!(stage.exists());
    for _ in 0..2 {
        fixture.maintenance_ok(&["--only", "prune"]);
        assert!(!stage.exists());
        assert!(decoy.exists());
        assert!(pack.join("pack.md").exists());
    }
}

#[test]
fn growth_manual_pack_refuses_an_unreadable_task() {
    let fixture = Fixture::new();
    let agent = agent_id(3);
    fixture.pack(&agent, 90);
    fixture.with_compose(|services| {
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "bad-task".into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("state".into(), number(0)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
    let out = fixture.maintenance(&["--only", "prune"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("dispatch_task_invalid"),
        "{out:?}"
    );
    assert!(
        fixture
            .data
            .join(format!("dispatch-packs/{PROJECT}/{agent}/pack.md"))
            .exists()
    );
}

#[test]
fn growth_manual_worktrees_protects_staged_only_content_and_rechecks_saved_copies() {
    let fixture = Fixture::new();
    let agent = agent_id(9);
    let path = fixture.data.join(format!("worktrees/{PROJECT}/{agent}"));
    Fixture::git(
        &fixture.data,
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    std::fs::write(path.join("one"), "B").unwrap();
    Fixture::git(&path, &["add", "one"]);
    std::fs::write(path.join("one"), "C").unwrap();
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert("copySweepSince".into(), number(1));
                Ok(None)
            })
            .unwrap();
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.clone(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("agentId".into(), text(&agent)),
                        ("role".into(), text("worker")),
                        ("status".into(), text("RETIRED")),
                        ("retiredAt".into(), text("2020-01-01T00:00:00.000Z")),
                        ("worktree".into(), text(path.to_str().unwrap())),
                        ("copySaved".into(), JsonValue::Bool(true)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
    for extra in [vec!["--dry-run"], vec![]] {
        let mut args = vec!["--only", "worktrees"];
        args.extend(extra);
        let out = fixture.maintenance(&args);
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("staged-changes"),
            "{out:?}"
        );
        assert_eq!(std::fs::read(path.join("one")).unwrap(), b"C");
        let staged = Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["show", ":one"])
            .output()
            .unwrap();
        assert_eq!(staged.stdout, b"B");
    }
    Fixture::git(&path, &["add", "one"]);
    std::fs::write(path.join(".wefton-keep"), "keep").unwrap();
    std::fs::write(path.join("new"), "new work").unwrap();
    fixture.maintenance_ok(&["--only", "worktrees"]);
    assert!(path.join("new").exists());
    std::fs::remove_file(path.join(".wefton-keep")).unwrap();
    fixture.maintenance_ok(&["--only", "worktrees"]);
    assert!(!path.exists());
    let refs = fixture.git_out(&["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"]);
    let saved = refs.lines().next().unwrap();
    assert_eq!(
        fixture.git_out(&["show", &format!("{saved}:new")]),
        "new work"
    );
}

#[test]
fn growth_manual_batch_fault_preserves_ref_and_reports_failure() {
    let fixture = Fixture::new();
    let batch = batch_id(80);
    let reference = format!("refs/heads/integration/{batch}");
    Fixture::git(&fixture.repo, &["update-ref", &reference, "HEAD"]);
    fixture.with_compose(|services| {
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        store
            .insert(
                "integration-batches",
                &InsertRecord {
                    id: batch,
                    fields: [
                        ("state".into(), text("promoted")),
                        ("integrationRef".into(), text(&reference)),
                        ("stackedTip".into(), number(13)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
    let out = fixture.maintenance(&["--only", "integration-branches"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("batch_invalid"),
        "{out:?}"
    );
    assert_eq!(
        fixture.git_out(&["rev-parse", &reference]),
        fixture.git_out(&["rev-parse", "HEAD"])
    );
}

fn rv_seed_agent(fixture: &Fixture, agent: &str) {
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text("worker")),
                        ("status".into(), text("IDLE")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
}

fn rv_seed_copy(fixture: &Fixture, agent: &str, path: &Path) {
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert("copySweepSince".into(), number(1));
                Ok(None)
            })
            .unwrap();
        state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("agentId".into(), text(agent)),
                        ("role".into(), text("worker")),
                        ("status".into(), text("RETIRED")),
                        ("retiredAt".into(), text("2020-01-01T00:00:00.000Z")),
                        ("worktree".into(), text(path.to_str().unwrap())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
}

#[test]
fn growth_runner_one_bad_sidecar_blocks_no_other_log() {
    let fixture = Fixture::new();
    let agent = agent_id(41);
    rv_seed_agent(&fixture, &agent);
    fixture.run_pair("run_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", &agent, 90);
    let bad_log = fixture.write_aged(
        "runs/run_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.log",
        b"recorded output",
        90,
    );
    fixture.write_aged("runs/run_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.json", b"{", 90);
    let out = runner_pass(&fixture);
    assert!(
        !fixture
            .data
            .join("runs/run_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.log")
            .exists(),
        "good eligible log must still go despite one bad sidecar; out={out:?} bad_log_exists={}",
        bad_log.exists()
    );
    assert!(bad_log.exists(), "uncertain file must stay");
}

#[test]
fn growth_runner_symlink_log_target_survives() {
    let fixture = Fixture::new();
    let agent = agent_id(42);
    rv_seed_agent(&fixture, &agent);
    let precious = fixture._temp.path().join("precious.txt");
    std::fs::write(&precious, "precious work").unwrap();
    let aged = std::time::SystemTime::now() - DAY * 90;
    std::fs::File::options()
        .write(true)
        .open(&precious)
        .unwrap()
        .set_modified(aged)
        .unwrap();
    let runs = fixture.data.join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::os::unix::fs::symlink(
        &precious,
        runs.join("run_cccccccccccccccccccccccccccccccc.log"),
    )
    .unwrap();
    let sidecar = serde_json::to_vec(&serde_json::json!({
        "projectId": PROJECT,
        "agentId": agent,
        "state": "done",
    }))
    .unwrap();
    fixture.write_aged(
        "runs/run_cccccccccccccccccccccccccccccccc.json",
        &sidecar,
        90,
    );
    let _ = runner_pass(&fixture);
    assert_eq!(
        std::fs::read(&precious).unwrap(),
        b"precious work",
        "symlink target outside the data folder must survive"
    );
}

#[test]
fn growth_copy_second_worktree_index_work_stays() {
    let fixture = Fixture::new();
    let agent = agent_id(43);
    let path = fixture.data.join(format!("worktrees/{PROJECT}/{agent}"));
    Fixture::git(
        &fixture.data,
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    let ext = fixture._temp.path().join("extwt");
    Fixture::git(
        &path,
        &["worktree", "add", "-b", "side", ext.to_str().unwrap()],
    );
    std::fs::write(ext.join("side"), "B").unwrap();
    Fixture::git(&ext, &["add", "side"]);
    std::fs::write(ext.join("side"), "C").unwrap();
    rv_seed_copy(&fixture, &agent, &path);
    fixture.maintenance_ok(&["--only", "worktrees"]);
    assert!(
        path.exists(),
        "copy with index-only work in its second worktree must stay"
    );
    let staged = Command::new("git")
        .arg("-C")
        .arg(&ext)
        .args(["show", ":side"])
        .output()
        .unwrap();
    assert_eq!(staged.stdout, b"B");
}

#[test]
fn growth_copy_staged_rename_then_edit_stays() {
    let fixture = Fixture::new();
    let agent = agent_id(44);
    let path = fixture.data.join(format!("worktrees/{PROJECT}/{agent}"));
    Fixture::git(
        &fixture.data,
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    Fixture::git(&path, &["mv", "one", "renamed"]);
    std::fs::write(path.join("renamed"), "B").unwrap();
    Fixture::git(&path, &["add", "renamed"]);
    std::fs::write(path.join("renamed"), "C").unwrap();
    rv_seed_copy(&fixture, &agent, &path);
    let out = fixture.maintenance(&["--only", "worktrees"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        path.exists(),
        "staged rename+edit must keep the copy: {out:?}"
    );
    let staged = Command::new("git")
        .arg("-C")
        .arg(&path)
        .args(["show", ":renamed"])
        .output()
        .unwrap();
    assert_eq!(staged.stdout, b"B");
}

#[test]
fn growth_copy_sparse_staged_work_kept_or_saved() {
    let fixture = Fixture::new();
    let agent = agent_id(45);
    let path = fixture.data.join(format!("worktrees/{PROJECT}/{agent}"));
    Fixture::git(
        &fixture.data,
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    std::fs::create_dir_all(path.join("sub")).unwrap();
    std::fs::create_dir_all(path.join("keep")).unwrap();
    std::fs::write(path.join("sub/two"), "base-two").unwrap();
    std::fs::write(path.join("keep/a"), "a").unwrap();
    Fixture::git(&path, &["add", "sub/two", "keep/a"]);
    Fixture::git(&path, &["commit", "-qm", "two"]);
    Fixture::git(&path, &["sparse-checkout", "init", "--cone"]);
    Fixture::git(&path, &["sparse-checkout", "set", "keep"]);
    // Stage a new version of the sparse (absent) file through the index.
    let blob = {
        let out = Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child.stdin.take().unwrap().write_all(b"staged-two")?;
                child.wait_with_output()
            })
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    Fixture::git(
        &path,
        &[
            "update-index",
            "--cacheinfo",
            &format!("100644,{blob},sub/two"),
        ],
    );
    rv_seed_copy(&fixture, &agent, &path);
    fixture.maintenance_ok(&["--only", "worktrees"]);
    if path.exists() {
        let staged = Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["show", ":sub/two"])
            .output()
            .unwrap();
        assert_eq!(staged.stdout, b"staged-two");
    } else {
        let refs = fixture.git_out(&["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"]);
        let saved = refs
            .lines()
            .any(|saved| fixture.git_out(&["show", &format!("{saved}:sub/two")]) == "staged-two");
        assert!(
            saved,
            "sparse staged work must be kept or saved; refs={refs}"
        );
    }
}

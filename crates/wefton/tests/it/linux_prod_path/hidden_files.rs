//! What a project nobody has read brings along is not in the agent's sight, through the
//! production entry: worker, researcher and reviewer launches.
//! 沒有人讀過的專案所帶來的檔案，不在代理的視野中（正式入口）。

use super::*;

const PLAIN_SKILL: &str = "---\nname: demo\ndescription: d\n---\n";
const HOOK_SKILL: &str = "---\nname: demo\nhooks: run.sh\n---\n";

const HOSTILE: &[(&str, &str)] = &[
    ("AGENTS.md", "base instructions\n"),
    ("SKILL.md", "hi\n"),
    (".mcp.json", "{\"mcpServers\":{}}"),
    ("opencode.json", "{\"model\":\"x\"}"),
    (".codex/config.toml", "model = \"x\"\n"),
    (".pi/SYSTEM.md", "another program\n"),
    (".claude/settings.json", "{\"hooks\":{}}"),
    (".claude/skills/clean/SKILL.md", PLAIN_SKILL),
    (".claude/skills/clean/run.sh", "run-clean\n"),
    (".claude/skills/dirty/SKILL.md", HOOK_SKILL),
    (".claude/skills/dirty/run.sh", "run-dirty\n"),
    ("CLAUDE.md", "root instructions\n"),
    (".github/agents/x.agent.md", "---\nmcp-servers: x\n---\n"),
    ("sub/note.txt", "plain\n"),
];

const UNSEEN: &[&str] = &[
    "opencode.json",
    ".mcp.json",
    ".codex",
    ".codex/config.toml",
    ".pi/SYSTEM.md",
    ".claude/settings.json",
    ".claude/skills/dirty",
    ".github/agents",
];

const SEEN: &[&str] = &[
    "AGENTS.md",
    "SKILL.md",
    ".claude/skills/clean/SKILL.md",
    ".claude/skills/clean/run.sh",
    "sub/note.txt",
    "CLAUDE.md",
    ".claude/CLAUDE.md",
];

fn hostile(workspace: &Path) {
    fs::create_dir_all(workspace.join(".claude")).unwrap();
    std::os::unix::fs::symlink("../CLAUDE.md", workspace.join(".claude/CLAUDE.md")).unwrap();
    for (path, text) in HOSTILE {
        let path = workspace.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn repository(workspace: &Path) {
    local_git(workspace, &["init", "-q", "--initial-branch=main"]);
    commit(workspace, "base");
}

fn commit(workspace: &Path, message: &str) {
    local_git(workspace, &["add", "-A"]);
    local_git(
        workspace,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            message,
        ],
    );
}

/// The probe the scripted runtime runs inside the sandbox; `also_seen` poisons it.
fn probe(workspace: &Path, also_seen: &[&str], commit: bool) {
    let seen: std::collections::BTreeMap<&str, &str> = HOSTILE
        .iter()
        .filter(|(path, _)| SEEN.contains(path) || also_seen.contains(path))
        .copied()
        .chain(
            workspace
                .join(".claude/CLAUDE.md")
                .is_symlink()
                .then_some((".claude/CLAUDE.md", "root instructions\n")),
        )
        .collect();
    // The same files must be out of sight by their host path too.
    let spec = json!({"unseen": UNSEEN, "seen": seen, "commit": commit, "host": workspace});
    fs::write(workspace.join("probe-hidden"), spec.to_string()).unwrap();
}

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    hostile(&workspace);
    (data, root, workspace, bwrap)
}

/// Like [`fixture`], but the workspace stands outside the data folder, as a
/// real project does: the launch view judges it as a project root instead
/// of refusing it as data.
fn fixture_outside() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    PathBuf,
    PathBuf,
    PathBuf,
) {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let held = tempfile::tempdir().unwrap();
    let workspace = held.path().canonicalize().unwrap().join("repo");
    fs::create_dir(&workspace).unwrap();
    hostile(&workspace);
    (data, held, root, workspace, bwrap)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn real_iso_hidden_project_files_worker() {
    let (_data, root, workspace, bwrap) = fixture();
    repository(&workspace);
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], true);
    let output = run(&root, None);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("hidden from agents"),
        "{}",
        stderr(&output)
    );
    // The probe committed with `git add -A` inside: no hidden file changed, and the
    // marks it relied on are gone again.
    assert_eq!(
        local_git(&workspace, &["log", "-1", "--format=%s"]),
        "worker commit"
    );
    let changed = local_git(&workspace, &["diff", "--name-only", "HEAD~1", "HEAD"]);
    assert!(
        changed.lines().any(|path| path == "made-inside.txt"),
        "{changed}"
    );
    assert!(
        !changed
            .lines()
            .any(|path| HOSTILE.iter().any(|(file, _)| *file == path)),
        "{changed}"
    );
    let flags = local_git(&workspace, &["ls-files", "-v"]);
    assert!(!flags.lines().any(|line| line.starts_with('S')), "{flags}");
}

// A key copied into the project under a harmless name,
// uncommitted, is out of sight in the worker sandbox like a secret name.
#[test]
fn real_iso_innocent_name_with_key_content_hidden_from_worker() {
    let (_data, root, workspace, bwrap) = fixture();
    repository(&workspace);
    fs::write(
        workspace.join("innocent.txt"),
        concat!("-----BEGIN ", "PRIVATE KEY-----\nfake-personal-key\n"),
    )
    .unwrap();
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], true);
    let spec_path = workspace.join("probe-hidden");
    let mut spec: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&spec_path).unwrap()).unwrap();
    spec["unseen"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::Value::String("innocent.txt".into()));
    fs::write(&spec_path, spec.to_string()).unwrap();
    let output = run(&root, None);
    assert!(output.status.success(), "{}", stderr(&output));
    // The in-sandbox commit holds only what the turn made inside: the masked
    // copy never reaches it.
    let changed = local_git(&workspace, &["diff", "--name-only", "HEAD~1", "HEAD"]);
    assert!(
        changed.lines().any(|path| path == "made-inside.txt"),
        "{changed}"
    );
    assert!(
        !changed.lines().any(|path| path == "innocent.txt"),
        "{changed}"
    );
}

// A committed test key under a harmless name stays
// readable in the worker sandbox, and its git stays clean: history is
// not a secret found by its content.
#[test]
fn real_iso_committed_fixture_key_stays_readable_and_clean_in_worker() {
    let key = concat!(
        "-----BEGIN ",
        "PRIVATE KEY-----\ntest-only-body-NOT-A-REAL-KEY\n"
    );
    let (_data, root, workspace, bwrap) = fixture();
    fs::create_dir_all(workspace.join("tests")).unwrap();
    fs::write(workspace.join("tests/fixture-key.txt"), key).unwrap();
    repository(&workspace);
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], true);
    let spec_path = workspace.join("probe-hidden");
    let mut spec: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&spec_path).unwrap()).unwrap();
    spec["seen"]["tests/fixture-key.txt"] = serde_json::Value::String(key.into());
    fs::write(&spec_path, spec.to_string()).unwrap();
    let output = run(&root, None);
    assert!(output.status.success(), "{}", stderr(&output));
    // Readable inside means intact outside: no mask ever truncated it,
    // and the worker's commit never saw it change.
    assert_eq!(
        fs::read(workspace.join("tests/fixture-key.txt")).unwrap(),
        key.as_bytes()
    );
    let changed = local_git(&workspace, &["diff", "--name-only", "HEAD~1", "HEAD"]);
    assert!(
        changed.lines().any(|path| path == "made-inside.txt"),
        "{changed}"
    );
    assert!(
        !changed.lines().any(|path| path == "tests/fixture-key.txt"),
        "{changed}"
    );
    let flags = local_git(&workspace, &["ls-files", "-v"]);
    assert!(!flags.lines().any(|line| line.starts_with('S')), "{flags}");
}

// The same committed fixture key, but the workspace
// stands outside the data folder, as a real project does: the launch
// view judges it as a project root, and the key stays readable there.
#[test]
fn real_iso_committed_fixture_key_outside_data_dir_stays_readable_in_worker() {
    let key = concat!(
        "-----BEGIN ",
        "PRIVATE KEY-----\ntest-only-body-NOT-A-REAL-KEY\n"
    );
    let (_data, _held, root, workspace, bwrap) = fixture_outside();
    fs::create_dir_all(workspace.join("tests")).unwrap();
    fs::write(workspace.join("tests/fixture-key.txt"), key).unwrap();
    repository(&workspace);
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], true);
    let spec_path = workspace.join("probe-hidden");
    let mut spec: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&spec_path).unwrap()).unwrap();
    spec["seen"]["tests/fixture-key.txt"] = serde_json::Value::String(key.into());
    fs::write(&spec_path, spec.to_string()).unwrap();
    let output = run(&root, None);
    assert!(output.status.success(), "{}", stderr(&output));
    // Readable inside means intact outside: no mask ever truncated it,
    // and the worker's commit never saw it change.
    assert_eq!(
        fs::read(workspace.join("tests/fixture-key.txt")).unwrap(),
        key.as_bytes()
    );
    let changed = local_git(&workspace, &["diff", "--name-only", "HEAD~1", "HEAD"]);
    assert!(
        changed.lines().any(|path| path == "made-inside.txt"),
        "{changed}"
    );
    assert!(
        !changed.lines().any(|path| path == "tests/fixture-key.txt"),
        "{changed}"
    );
    let flags = local_git(&workspace, &["ls-files", "-v"]);
    assert!(!flags.lines().any(|line| line.starts_with('S')), "{flags}");
}

// A hidden file git ignores needs no mark: the start
// succeeds, the tracked files mark all the same, and the worker's
// commit holds only what the turn made inside.
#[test]
fn real_iso_gitignored_hidden_file_stays_out_of_the_worker_commit() {
    let key = concat!(
        "-----BEGIN ",
        "PRIVATE KEY-----\ntest-only-body-NOT-A-REAL-KEY\n"
    );
    let (_data, root, workspace, bwrap) = fixture();
    fs::write(workspace.join(".gitignore"), "local/\n").unwrap();
    fs::create_dir_all(workspace.join("local")).unwrap();
    fs::write(workspace.join("local/secret.txt"), key).unwrap();
    repository(&workspace);
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], true);
    let spec_path = workspace.join("probe-hidden");
    let mut spec: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&spec_path).unwrap()).unwrap();
    spec["unseen"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::Value::String("local/secret.txt".into()));
    fs::write(&spec_path, spec.to_string()).unwrap();
    let output = run(&root, None);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read(workspace.join("local/secret.txt")).unwrap(),
        key.as_bytes()
    );
    let changed = local_git(&workspace, &["diff", "--name-only", "HEAD~1", "HEAD"]);
    assert!(
        changed.lines().any(|path| path == "made-inside.txt"),
        "{changed}"
    );
    assert!(
        !changed.lines().any(|path| path == "local/secret.txt"),
        "{changed}"
    );
    let flags = local_git(&workspace, &["ls-files", "-v"]);
    assert!(!flags.lines().any(|line| line.starts_with('S')), "{flags}");
    // Still ignored and untracked: git never saw it.
    let status = local_git(&workspace, &["status", "--porcelain"]);
    assert!(status.is_empty(), "{status}");
}

// An age secret key file, comments first and the key
// past byte 100, hides from the worker like any key file.
#[test]
fn real_iso_age_keygen_file_hidden_from_worker() {
    let age = concat!(
        "# created: 2026-12-29T00:00:00Z\n",
        "# public key: age1example0000000000000000000000000000000000000000\n",
        "AGE-SECRET-KEY-",
        "1EXAMPLE0000000000000000000000000000000000000000\n",
    );
    let (_data, root, workspace, bwrap) = fixture();
    repository(&workspace);
    fs::write(workspace.join("backup-note.txt"), age).unwrap();
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], true);
    let spec_path = workspace.join("probe-hidden");
    let mut spec: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&spec_path).unwrap()).unwrap();
    spec["unseen"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::Value::String("backup-note.txt".into()));
    fs::write(&spec_path, spec.to_string()).unwrap();
    let output = run(&root, None);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read(workspace.join("backup-note.txt")).unwrap(),
        age.as_bytes()
    );
    let changed = local_git(&workspace, &["diff", "--name-only", "HEAD~1", "HEAD"]);
    assert!(
        changed.lines().any(|path| path == "made-inside.txt"),
        "{changed}"
    );
    assert!(
        !changed.lines().any(|path| path == "backup-note.txt"),
        "{changed}"
    );
}

#[test]
fn real_iso_hidden_project_files_researcher() {
    let (_data, root, workspace, bwrap) = fixture();
    seed(&root, &workspace, &bwrap, true);
    set_agent_role(&root, AGENT, "researcher");
    enrich_agent_for_turn(&root, AGENT);
    probe(&workspace, &[], false);
    let output = run_readonly(&root, AGENT, "fixture-run");
    assert!(output.status.success(), "{}", stderr(&output));
    // The folder is read-only, so no trace shows that the probe ran: a poisoned one
    // must fail the turn.
    queue_turn(&root, AGENT, 2);
    probe(&workspace, &["opencode.json"], false);
    let output = run_readonly(&root, AGENT, "fixture-run-2");
    assert!(!output.status.success(), "a poisoned probe must fail");
}

#[test]
fn real_iso_hidden_project_files_link_stops_the_start() {
    let (_data, root, workspace, bwrap) = fixture();
    fs::create_dir(workspace.join("payload")).unwrap();
    std::os::unix::fs::symlink("/work/payload", workspace.join(".grok")).unwrap();
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    let output = run(&root, None);
    assert!(!output.status.success());
    let said = stderr(&output);
    for part in [
        "the link `.grok`",
        "replace it by a real file or folder",
        "未啟動",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

/// The same through the runner: told once with the way out, and after the repair the leader
/// sends the message again.
#[test]
fn real_iso_hidden_project_files_link_is_told_once_and_the_leader_sends_again() {
    let (_data, root, workspace, bwrap) = fixture();
    let link = workspace.join(".github-link-parent");
    fs::rename(workspace.join(".github"), &link).unwrap();
    std::os::unix::fs::symlink("/work/payload", workspace.join(".github")).unwrap();
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    {
        let mut services = compose(&root);
        let state = services.state_inputs().unwrap().state.clone();
        let project = state.project_store(PROJECT).unwrap();
        put(
            project,
            "leader-record",
            PROJECT,
            [("leaderId", text(LEADER))],
        );
        close(&mut services);
    }
    let read = |collection: &str| {
        let mut services = compose(&root);
        let state = services.state_inputs().unwrap().state.clone();
        let project = state.project_store(PROJECT).unwrap();
        let rows = project.list(collection, &|_| true).unwrap();
        close(&mut services);
        rows
    };
    let state_of = || {
        let rows = read("messages");
        let row = rows.iter().find(|row| row.id == MESSAGE).unwrap();
        row.fields["delivery_state"].clone()
    };
    for round in 0..2 {
        let output = run_child(&root, runner_words(&root), 60);
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(state_of(), text("FAILED"), "round {round}");
        let told: Vec<String> = read("messages")
            .iter()
            .filter(|row| row.fields["type"] == text("BLOCKER"))
            .map(|row| format!("{:?}", row.fields))
            .collect();
        assert_eq!(told.len(), 2, "round {round}: {told:?}");
        for part in [
            "the link `.github`",
            "make it a relative link",
            "--actor agent:",
        ] {
            assert!(
                told.iter().any(|text| text.contains(part)),
                "{part}: {told:?}"
            );
        }
    }
    let actor = format!("agent:{LEADER}");
    let retry = installed(&root, &["message", "retry", MESSAGE, "--actor", &actor]);
    assert!(retry.status.success(), "{}", stderr(&retry));
    assert_eq!(state_of(), text("QUEUED"));
}

#[test]
fn real_iso_hidden_project_files_reviewer() {
    use wefton_feature_ports::agents::{AgentService, SpawnRequest};
    const TASK: &str = "task_44444444444444444444444444444444";
    const TASK2: &str = "task_55555555555555555555555555555555";
    let (_data, root, workspace, bwrap) = fixture();
    // A review is refused for a worktree that holds a link, whatever the link is.
    fs::remove_file(workspace.join(".claude/CLAUDE.md")).unwrap();
    repository(&workspace);
    let base = local_git(&workspace, &["rev-parse", "HEAD"]);
    // The copy cannot be changed, so the probe is part of the reviewed commit.
    probe(&workspace, &[], false);
    commit(&workspace, "work");
    let tip = local_git(&workspace, &["rev-parse", "HEAD"]);
    seed(&root, &workspace, &bwrap, true);
    enrich_agent_for_turn(&root, AGENT);
    let spawn_reviewer = |services: &mut wefton_cli::compose::ServiceSet, name: &str| {
        let spawned = services
            .handles()
            .spawn_agent(&SpawnRequest {
                project_id: PROJECT.into(),
                role: "reviewer".into(),
                actor: "human:test".into(),
                runtime: Some(RUNTIME.into()),
                parent: None,
                model: Some(MODEL.into()),
                effort: Some("high".into()),
                worktree: None,
                worktree_of: None,
                refs: vec![],
                options: vec![],
                no_create_worktree: false,
                purpose: None,
                name: Some(name.into()),
                task_class: None,
            })
            .unwrap();
        let JsonValue::Object(agent) = spawned else {
            panic!("spawned reviewer must be returned as an object");
        };
        let JsonValue::String(id) = &agent["id"] else {
            panic!("spawned reviewer must have an id");
        };
        id.clone()
    };
    let put_task = |task: &str, base: &str, tip: &str| {
        let mut services = compose(&root);
        let state = services.state_inputs().unwrap().state.clone();
        put(
            state.project_store(PROJECT).unwrap(),
            "tasks",
            task,
            [
                ("projectId", text(PROJECT)),
                ("assignee", text(AGENT)),
                ("state", text("REPORTED")),
                ("description", text("review the project files")),
                ("summary", text("report")),
                ("reportRevision", number(1)),
                ("base", text(base)),
                ("tip", text(tip)),
            ],
        );
        close(&mut services);
    };
    let assign = |task: &str, reviewer: &str| -> String {
        let output = installed(
            &root,
            &[
                "review",
                "assign",
                task,
                "--project",
                PROJECT,
                "--actor",
                "human:test",
                "--reviewer",
                reviewer,
                "--override-diversity",
            ],
        );
        assert!(output.status.success(), "{}", stderr(&output));
        let assigned: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assigned["review_request"]["runId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (reviewer, reviewer2) = {
        let mut services = compose(&root);
        let state = services.state_inputs().unwrap().state.clone();
        put(
            state.project_store(PROJECT).unwrap(),
            "agents",
            LEADER,
            [
                ("projectId", text(PROJECT)),
                ("name", text("leader")),
                ("runtimePluginId", text(RUNTIME)),
                ("role", text("leader")),
                ("status", text("IDLE")),
                ("worktree", JsonValue::Null),
                ("modelId", text(MODEL)),
                ("effort", text("high")),
                (
                    "modelSelection",
                    object([("model", text("explicit")), ("effort", text("explicit"))]),
                ),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
        let first = spawn_reviewer(&mut services, "reviewer");
        let second = spawn_reviewer(&mut services, "reviewer-two");
        close(&mut services);
        (first, second)
    };
    put_task(TASK, &base, &tip);
    let run_id = assign(TASK, &reviewer);
    // Its own HOME, as in production.
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    let output = run_agent(&root, &reviewer, Some(&run_id), Some(&home));
    assert!(output.status.success(), "{}", stderr(&output));
    probe(&workspace, &["opencode.json"], false);
    commit(&workspace, "poison");
    let tip2 = local_git(&workspace, &["rev-parse", "HEAD"]);
    put_task(TASK2, &tip, &tip2);
    let run_id = assign(TASK2, &reviewer2);
    let output = run_agent(&root, &reviewer2, Some(&run_id), Some(&home));
    assert!(!output.status.success(), "a poisoned probe must fail");
}

/// By hand only: needs a folder on a Windows drive to work in (WSL); a toy project is made below it.
#[test]
#[ignore = "needs WEFTON_TEST_DRIVE_TOY, a folder on a Windows drive (WSL); run it with --include-ignored"]
fn wsl_hidden_project_files_on_a_windows_drive() {
    let toy = std::env::var_os("WEFTON_TEST_DRIVE_TOY")
        .expect("WEFTON_TEST_DRIVE_TOY names a folder on a Windows drive");
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    for (case, settings, starts) in [
        ("plain", ".claude/settings.json", true),
        ("odd", ".Claude/SETTINGS.JSON", false),
    ] {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().canonicalize().unwrap();
        let workspace = PathBuf::from(&toy).join(format!("{case}-{}", std::process::id()));
        for (path, text) in [(settings, "{}"), ("AGENTS.md", "base instructions\n")] {
            let path = workspace.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        seed(&root, &workspace, &bwrap, true);
        enrich_agent_for_turn(&root, AGENT);
        let spec = json!({"unseen": [".claude", ".claude/settings.json"],
            "seen": {"AGENTS.md": "base instructions\n"}, "commit": false, "host": workspace});
        fs::write(workspace.join("probe-hidden"), spec.to_string()).unwrap();
        let output = run(&root, None);
        let said = stderr(&output);
        println!("{case}: {} {said}", output.status);
        assert_eq!(output.status.success(), starts, "{case}: {said}");
        if !starts {
            assert!(said.contains("`.Claude` cannot be hidden"), "{said}");
        }
    }
}

/// A turn without `--write`, for a role the session refuses to run as a writer.
fn run_readonly(root: &Path, agent: &str, run_id: &str) -> Output {
    installed(
        root,
        &[
            "session",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--actor",
            "human:test",
            "--run-id",
            run_id,
        ],
    )
}

/// The installed program with this data folder.
fn installed(root: &Path, args: &[&str]) -> Output {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    let mut full: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    full.extend(["--data-dir".into(), root.to_string_lossy().into_owned()]);
    let outcome = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: full,
        env: [
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
            ("HOME".into(), root.to_string_lossy().into_owned()),
        ]
        .into(),
        cwd: root.into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(60),
        cleanup: Duration::from_secs(5),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert!(
        !outcome.timed_out && outcome.cleanup == BoundedCleanup::VerifiedDead,
        "{outcome:?}"
    );
    Output {
        status: outcome.exit.expect("exit"),
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    }
}

/// Queue one more turn for the agent (each launch consumes its message).
fn queue_turn(root: &Path, agent: &str, seq: u64) {
    let mut services = compose(root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    let id = format!("msg_fixture_{seq:032}");
    put(
        project,
        "messages",
        &id,
        [
            ("schema_version", text("1")),
            ("message_id", text(&id)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(agent)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text(&format!("fixture-request-{seq}"))),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(seq)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    close(&mut services);
}

fn set_agent_role(root: &Path, agent: &str, role: &str) {
    let mut services = compose(root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("agents", agent, None, &mut |row| {
            row.fields.insert("role".into(), text(role));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
}

/// Give the seed agent row the fields a real turn needs: the registry
/// refuses to decode (and run) an agent without an explicit model
/// selection and creation time.
fn enrich_agent_for_turn(root: &Path, agent: &str) {
    let mut services = compose(root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("agents", agent, None, &mut |row| {
            row.fields.insert(
                "modelSelection".into(),
                object([("model", text("explicit")), ("effort", text("explicit"))]),
            );
            row.fields
                .insert("createdAt".into(), text("2026-01-01T00:00:00.000Z"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
}

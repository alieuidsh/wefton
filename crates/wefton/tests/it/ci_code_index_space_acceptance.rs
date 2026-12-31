//! ACCEPTANCE: Linux real-space exposure through `BubblewrapBackend` + `linux_exec` + `OuterProbe` .
//! (production CLI lifecycle triggers: `project open`, `task report`, `review promote`,
//! `review assign` lazy repair, `agent retire`, plus post-shutdown scoped `zero_resident` `/proc` check),
//! and worker/reviewer authorized mount isolation + space discard.
//!
//! Drives the REAL installed `wefton` CLI binary for all lifecycle triggers and lazy repair
//! (zero direct `on_*` calls; `prepare_space_code_index_mount_with` is used only to build
//! `CodeIndexMount` inputs for the in-process `BubblewrapBackend` test because `current_exe()`
//! inside `cargo test` is the test runner) and runs `wefton find` + `wefton index status` +
//! `wefton mcp` inside an outer-verified Bubblewrap space with `<data>` host-masked.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

use wefton::code_index_triggers::prepare_space_code_index_mount_with;
use wefton_code_index::bounds::{IndexBounds, IsolatedParserSession};
use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::exposure::build_linux_code_index_mount;
use wefton_code_index::generations::{GenerationPointer, RepoIndexPaths};
use wefton_code_index::incremental::{OverlayBuildRequest, build_space_overlay};
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_contracts::platform_records::BackendLaunchResult;
use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackend};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_isolation_backends::code_index_mount::CodeIndexMount;
use wefton_isolation_backends::linux_bubblewrap::{HostMask, with_launch_inputs};
use wefton_review::integration_queue as queue;
use wefton_state_ports::store::{InsertRecord, StatePorts};

use crate::harness::code_index_space::{build_launch_inputs, make_spawn_request};

const HUMAN: &str = "human:operator";
const LEADER: &str = "agent_00000000000000000000000000000099";
const SPACE_A: &str = "agent_0000000000000000000000000000000a";
const SPACE_B: &str = "agent_0000000000000000000000000000000b";
const REVIEWER: &str = "agent_0000000000000000000000000000000c";
const TASK_ID: &str = "task_00000000000000000000000000000001";
const TASK_ID_2: &str = "task_00000000000000000000000000000002";
const PROJ_BETA: &str = "project_0000000000000000000000000000000b";

fn run_git(repo: &Path, args: &[&str]) -> String {
    let out = wefton_testkit::git::command()
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "G15 Space Test")
        .env("GIT_AUTHOR_EMAIL", "g15-space@example.test")
        .env("GIT_COMMITTER_NAME", "G15 Space Test")
        .env("GIT_COMMITTER_EMAIL", "g15-space@example.test")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.name", "G15 Space Test"]);
    run_git(dir, &["config", "user.email", "g15-space@example.test"]);
    run_git(dir, &["config", "commit.gpgsign", "false"]);
}

fn run_wefton(data: &Path, cwd: &Path, actor: &str, args: &[&str]) -> Output {
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.current_dir(cwd)
        .env("WEFTON_DATA_DIR", data)
        .env_remove("META_API_KEY")
        .env_remove("WEFTON_ACTOR")
        .args(args);
    if actor.starts_with("agent:") {
        cmd.args(["--actor", actor]);
    } else {
        cmd.env("WEFTON_ACTOR", actor);
    }
    for key in [
        "WEFTON_AGENT",
        "WEFTON_AGENT_ID",
        "WEFTON_PRINCIPAL",
        "WEFTON_PROJECT",
        "WEFTON_PROJECT_ID",
        "WEFTON_CODE_INDEX_DIR",
        "WEFTON_CODE_INDEX_REPO_ID",
        "WEFTON_CODE_INDEX_SPACE_ID",
    ] {
        cmd.env_remove(key);
    }
    cmd.output().expect("spawn wefton CLI")
}

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn transcript(out: &Output) -> String {
    format!(
        "status={:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn real_iso_bubblewrap_space_runs_wefton_search_and_mcp_enforces_scope_and_triggers_zero_resident()
{
    if !crate::bwrap_probe::available() {
        return;
    }
    // The launched guest runs below the turn supervisor, which only the
    // real `wefton` binary serves as; without that premise the test skips.
    let Some(_helper) = crate::harness::real_helper::RealHelper::set() else {
        eprintln!("SKIP: rerun with --features test-runtime and a built wefton binary");
        return;
    };
    let tmp = crate::ci_code_index_scratch::ScratchDir::new("ci06-real");
    let root = tmp.path.canonicalize().unwrap();
    let data = root.join("data");
    fs::create_dir_all(data.join("locks")).unwrap();
    fs::create_dir_all(data.join("budget")).unwrap();
    fs::create_dir_all(data.join("sandbox")).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();

    // Initialize sandbox policy so real `wefton project open` is authorized on this scratch data dir.
    let fake_bin = root.join("fake-sandbox-bin");
    fs::create_dir_all(&fake_bin).unwrap();
    for name in ["podman", "bwrap"] {
        let p = fake_bin.join(name);
        fs::write(&p, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let init_out = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&root)
        .env("PATH", format!("{}:/usr/bin:/bin", fake_bin.display()))
        .env("WEFTON_TEST_SANDBOX_ACTOR", HUMAN)
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .args([
            "--exact",
            "sr_wf13_promote_bisect_acceptance::real_iso_sandbox_init_run",
            "--nocapture",
        ])
        .output()
        .expect("run sandbox init");
    assert!(
        init_out.status.success(),
        "sandbox init failed: {}",
        transcript(&init_out)
    );

    assert!(
        String::from_utf8_lossy(&init_out.stdout).contains("running 1 test"),
        "sandbox init selector did not run: {}",
        transcript(&init_out)
    );

    // Approve scratch root for real `wefton project open`.
    let approved_roots = data.join("sandbox/approved-roots.json");
    fs::write(
        &approved_roots,
        serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&approved_roots, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();

    // 1. Real project repo + unrelated `PROJ_BETA`.
    let repo_alpha = root.join("repo-alpha");
    init_repo(&repo_alpha);
    fs::write(
        repo_alpha.join("src/base.rs"),
        "pub fn base_alpha_fn() -> u32 { 101 }\n",
    )
    .unwrap();
    run_git(&repo_alpha, &["add", "."]);
    run_git(&repo_alpha, &["commit", "-m", "base"]);
    let base_commit = run_git(&repo_alpha, &["rev-parse", "HEAD"]);

    // 2. REAL CLI `wefton project open` -> MUST build base index automatically!
    let open_out = run_wefton(
        &data,
        &repo_alpha,
        HUMAN,
        &["project", "open", "--repo", repo_alpha.to_str().unwrap()],
    );
    assert!(
        open_out.status.success(),
        "wefton project open failed: {}",
        transcript(&open_out)
    );
    let open_json: serde_json::Value =
        serde_json::from_slice(&open_out.stdout).expect("project open JSON");
    let proj_alpha = open_json["id"]
        .as_str()
        .expect("project open id")
        .to_owned();
    let paths_alpha = RepoIndexPaths::new(&data, &proj_alpha).unwrap();
    // `project open` returns at once while the base index builds in the
    // background; wait for the builder to publish CURRENT.
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    let opened_base_ptr = loop {
        match GenerationPointer::read_file(&paths_alpha.base_pointer_path()) {
            Ok(pointer) => break pointer,
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(error) => panic!(
                "real `wefton project open` must build base index CURRENT pointer: {error:?}"
            ),
        }
    };
    assert_eq!(opened_base_ptr.commit, base_commit);

    // Prepare sibling worker private git copies (`space-a`, `space-b`) using wefton's real
    // Linux private-copy worker model (`<worktree>/.git` + `wefton/<proj>/<name>` branch).
    let proj_branch_prefix: String = proj_alpha.to_lowercase().chars().take(16).collect();
    let branch_a = format!("wefton/{proj_branch_prefix}/{SPACE_A}");
    let branch_b = format!("wefton/{proj_branch_prefix}/{SPACE_B}");

    let wt_a = root.join("wt-space-a");
    run_git(
        &root,
        &[
            "clone",
            "--no-hardlinks",
            repo_alpha.to_str().unwrap(),
            wt_a.to_str().unwrap(),
        ],
    );
    run_git(&wt_a, &["config", "user.name", "G15 Space Test"]);
    run_git(&wt_a, &["config", "user.email", "g15-space@example.test"]);
    run_git(&wt_a, &["config", "commit.gpgsign", "false"]);
    run_git(&wt_a, &["checkout", "-b", &branch_a]);
    fs::write(
        wt_a.join("src/space_a.rs"),
        "pub fn space_a_only() -> u32 { 202 }\n",
    )
    .unwrap();
    run_git(&wt_a, &["add", "."]);
    run_git(&wt_a, &["commit", "-m", "space-a work"]);
    let commit_a1 = run_git(&wt_a, &["rev-parse", "HEAD"]);

    let wt_b = root.join("wt-space-b");
    run_git(
        &root,
        &[
            "clone",
            "--no-hardlinks",
            repo_alpha.to_str().unwrap(),
            wt_b.to_str().unwrap(),
        ],
    );
    run_git(&wt_b, &["config", "user.name", "G15 Space Test"]);
    run_git(&wt_b, &["config", "user.email", "g15-space@example.test"]);
    run_git(&wt_b, &["config", "commit.gpgsign", "false"]);
    run_git(&wt_b, &["checkout", "-b", &branch_b]);
    fs::write(
        wt_b.join("src/space_b.rs"),
        "pub fn secret_space_b_only() -> u32 { 303 }\n",
    )
    .unwrap();
    run_git(&wt_b, &["add", "."]);
    run_git(&wt_b, &["commit", "-m", "space-b work"]);

    let repo_beta = root.join("repo-beta");
    init_repo(&repo_beta);
    fs::write(
        repo_beta.join("src/beta.rs"),
        "pub fn secret_repo_beta() -> u32 { 909 }\n",
    )
    .unwrap();
    run_git(&repo_beta, &["add", "."]);
    run_git(&repo_beta, &["commit", "-m", "beta base"]);
    let beta_built = build_base_index(
        &BaseBuildRequest {
            data_dir: data.clone(),
            repo_id: PROJ_BETA.into(),
            repo_root: repo_beta.clone(),
            rev: "HEAD".into(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(10_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build repo-beta base");

    // Register real agent & task rows in the opened project store so real CLI commands operate on them.
    let filesystem =
        wefton_host_state::fs_boundary::host_filesystem_adapter(&data).expect("host fs");
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&data, vec![]).expect("creds");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 4 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let state: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    ));
    let proj_store = state.project_store(&proj_alpha).unwrap();
    let agent_record = |id: &str, role: &str, wt: &Path| InsertRecord {
        id: id.into(),
        fields: BTreeMap::from([
            ("projectId".into(), text(&proj_alpha)),
            ("name".into(), text(id)),
            ("role".into(), text(role)),
            ("runtimePluginId".into(), text("runtime")),
            ("status".into(), text("IDLE")),
            ("worktree".into(), text(&wt.to_string_lossy())),
            ("createdAt".into(), text("2026-12-18T00:00:00.000Z")),
            (
                "modelSelection".into(),
                JsonValue::Object(BTreeMap::from([
                    ("model".into(), text("route")),
                    ("effort".into(), text("route")),
                ])),
            ),
        ]),
    };
    proj_store
        .insert("agents", &agent_record(SPACE_A, "worker", &wt_a))
        .unwrap();
    proj_store
        .insert("agents", &agent_record(SPACE_B, "worker", &wt_b))
        .unwrap();
    proj_store
        .insert("agents", &agent_record(LEADER, "leader", &repo_alpha))
        .unwrap();
    proj_store
        .insert("agents", &agent_record(REVIEWER, "reviewer", &repo_alpha))
        .unwrap();
    let failed_index_task = "task_00000000000000000000000000000003";
    for tid in [TASK_ID, TASK_ID_2, failed_index_task] {
        proj_store
            .insert(
                "tasks",
                &InsertRecord {
                    id: tid.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(&proj_alpha)),
                        ("state".into(), text("ASSIGNED")),
                        ("assignee".into(), text(SPACE_A)),
                        ("checks".into(), JsonValue::Array(vec![text("ok")])),
                        ("runnerEvidence".into(), JsonValue::Object(BTreeMap::new())),
                    ]),
                },
            )
            .unwrap();
    }

    // 3. REAL CLI `wefton task report` -> MUST publish `CURRENT-space-a` overlay automatically!
    let report_summary = format!("done tip={commit_a1}");
    // A broken base pointer must not undo the report or silently leave
    // the lead relying on a stale overlay. The next report repairs it.
    let pointer = paths_alpha.base_pointer_path();
    let saved = paths_alpha.repo_dir.join("saved-pointer");
    fs::rename(&pointer, &saved).unwrap();
    fs::write(&pointer, b"broken").unwrap();
    let failed_refresh = run_wefton(
        &data,
        &wt_a,
        &format!("agent:{SPACE_A}"),
        &[
            "task",
            "report",
            failed_index_task,
            "--summary",
            &report_summary,
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(
        failed_refresh.status.success(),
        "{}",
        transcript(&failed_refresh)
    );
    assert!(
        String::from_utf8_lossy(&failed_refresh.stderr).contains("index may be stale"),
        "{}",
        transcript(&failed_refresh)
    );
    fs::rename(saved, pointer).unwrap();

    let report_out = run_wefton(
        &data,
        &wt_a,
        &format!("agent:{SPACE_A}"),
        &[
            "task",
            "report",
            TASK_ID,
            "--summary",
            &report_summary,
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(
        report_out.status.success(),
        "wefton task report failed: {}",
        transcript(&report_out)
    );
    let ov_a_ptr =
        GenerationPointer::read_file(&paths_alpha.repo_dir.join(format!("CURRENT-{SPACE_A}")))
            .expect("real `wefton task report` must publish CURRENT-<space-a> overlay");
    assert_eq!(ov_a_ptr.commit, commit_a1);

    // 4. Commit turn 2 in `wt_a` and report `TASK_ID_2` through REAL CLI `wefton task report` ->
    //    MUST refresh `CURRENT-<space-a>` to the new HEAD (`commit_a2`)!
    fs::write(
        wt_a.join("src/space_a_turn2.rs"),
        "pub fn space_a_turn2_fn() -> u32 { 203 }\n",
    )
    .unwrap();
    run_git(&wt_a, &["add", "."]);
    run_git(&wt_a, &["commit", "-m", "space-a turn 2"]);
    let commit_a2 = run_git(&wt_a, &["rev-parse", "HEAD"]);

    let report2_summary = format!("done tip={commit_a2}");
    let report2_out = run_wefton(
        &data,
        &wt_a,
        &format!("agent:{SPACE_A}"),
        &[
            "task",
            "report",
            TASK_ID_2,
            "--summary",
            &report2_summary,
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(
        report2_out.status.success(),
        "wefton task report (turn 2) failed: {}",
        transcript(&report2_out)
    );
    let ov_a_turn2 =
        GenerationPointer::read_file(&paths_alpha.repo_dir.join(format!("CURRENT-{SPACE_A}")))
            .expect("real `wefton task report` (turn 2) must refresh CURRENT-<space-a>");
    assert_eq!(ov_a_turn2.commit, commit_a2);

    let wefton_bin = PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
        .canonicalize()
        .unwrap();
    let isolated_extractor =
        IsolatedParserSession::for_wefton_binary(wefton_bin.clone(), &IndexBounds::default());

    let ov_b = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data.clone(),
            repo_id: proj_alpha.clone(),
            space_id: SPACE_B.into(),
            repo_root: wt_b.clone(),
            space_rev: "HEAD".into(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(12_000),
        },
        &Fts5TrigramBackend::default(),
        &isolated_extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build space-b overlay");

    // 5. Worker receives own overlay; reviewer receives reviewed task assignee's overlay!
    let worker_a_req = make_spawn_request(
        &data,
        &wt_a,
        &proj_alpha,
        "worker",
        SPACE_A,
        vec![TASK_ID.into()],
        "cancel-a",
    );
    let mount_a: CodeIndexMount =
        prepare_space_code_index_mount_with(state.as_ref(), &worker_a_req, &isolated_extractor)
            .expect("worker space-a must receive CodeIndexMount");
    assert_eq!(mount_a.repo_id, proj_alpha);
    assert_eq!(
        mount_a.overlay.as_ref().map(|o| o.space_id.as_str()),
        Some(SPACE_A)
    );

    let reviewer_req = make_spawn_request(
        &data,
        &wt_a,
        &proj_alpha,
        "reviewer",
        "reviewer-1",
        vec![TASK_ID.into()],
        "cancel-rev",
    );
    let mount_rev: CodeIndexMount =
        prepare_space_code_index_mount_with(state.as_ref(), &reviewer_req, &isolated_extractor)
            .expect("reviewer must receive authorized assignee space-a mount");
    assert_eq!(
        mount_rev.overlay.as_ref().map(|o| o.space_id.as_str()),
        Some(SPACE_A)
    );

    // 6. Security refusals + REAL outer-verified Bubblewrap space execution with `<data>` masked!
    let probe_dir = root.join("probe-bin");
    let state_dir = root.join("agent-state");
    fs::create_dir_all(&probe_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    fs::write(state_dir.join("auth.json"), "{}").unwrap();

    let probe_script = format!(
        concat!(
            "#!/bin/sh\n",
            "set -eu\n",
            "test \"$WEFTON_CODE_INDEX_DIR\" = \"/run/wefton-index\"\n",
            "test \"$WEFTON_CODE_INDEX_REPO_ID\" = \"{}\"\n",
            "test \"$WEFTON_CODE_INDEX_SPACE_ID\" = \"{}\"\n",
            "echo \"FIND_BASE=$(/opt/wefton/bin/wefton find symbol base_alpha_fn --worktree /work)\"\n",
            "echo \"FIND_OV=$(/opt/wefton/bin/wefton find symbol space_a_turn2_fn --worktree /work)\"\n",
            "echo \"FIND_SIB=$(/opt/wefton/bin/wefton find symbol secret_space_b_only --space {} --worktree /work)\"\n",
            "echo \"IDX_STATUS=$(/opt/wefton/bin/wefton index status)\"\n",
            "mkdir -p /tmp/mcp-audit\n",
            "MCP_OUT=$(printf '%s\\n%s\\n' \\\n",
            "  '{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":\"2024-11-05\"}}}}' \\\n",
            "  '{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"wefton_search\",\"arguments\":{{\"query\":\"space_a_only\",\"source\":\"code\",\"code_kind\":\"symbol\"}}}}}}' \\\n",
            "  | /opt/wefton/bin/wefton mcp --data-dir /tmp/mcp-audit)\n",
            "echo \"MCP_OUT=$MCP_OUT\"\n",
            "if [ -e \"/run/wefton-index/CURRENT-{}\" ]; then echo LEAK_SIB_PTR; exit 11; fi\n",
            "if [ -r {:?} ]; then echo LEAK_SIB_HOST; exit 12; fi\n",
            "if [ -r {:?} ]; then echo LEAK_BETA_HOST; exit 13; fi\n",
            "if ( : > /run/wefton-index/evil.tmp ) 2>/dev/null; then echo WRITE_CREATE_OK; exit 14; fi\n",
            "if ( printf x >> /run/wefton-index/CURRENT ) 2>/dev/null; then echo WRITE_APPEND_OK; exit 15; fi\n",
            "if mv /run/wefton-index/CURRENT /run/wefton-index/MOVED 2>/dev/null; then echo RENAME_OK; exit 16; fi\n",
            "if rm /run/wefton-index/CURRENT 2>/dev/null; then echo DELETE_OK; exit 17; fi\n",
            "if ls /run/wefton-index/*-wal /run/wefton-index/*-shm /run/wefton-index/*-journal 2>/dev/null; then echo SIDECAR_FOUND; exit 18; fi\n",
            "echo SPACE_PROBE_ALL_OK\n",
        ),
        proj_alpha,
        SPACE_A,
        SPACE_B,
        SPACE_B,
        ov_b.db_path.to_string_lossy(),
        beta_built.db_path.to_string_lossy(),
    );
    let probe_path = probe_dir.join("probe.sh");
    fs::write(&probe_path, probe_script).unwrap();
    fs::set_permissions(&probe_path, fs::Permissions::from_mode(0o755)).unwrap();

    let spawn_refusal = |mount: CodeIndexMount, verify_outer: bool| {
        let (proc, cancel) = wefton_process::tree_supervision::native_tree_supervisor(false)
            .for_cancellation_run()
            .unwrap();
        let req = make_spawn_request(
            &data,
            &wt_a,
            &proj_alpha,
            "worker",
            SPACE_A,
            vec![TASK_ID.into()],
            cancel.reference(),
        );
        let inputs = build_launch_inputs(&req, &probe_dir, &wefton_bin, &wt_a, &state_dir);
        let backend = with_launch_inputs(Arc::new(proc), inputs, None)
            .with_scope_limits(
                wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                    .unwrap(),
            )
            .with_work_ref("ci06-refuse");
        let backend = if verify_outer {
            backend.with_verified_outer_boundary()
        } else {
            backend
        };
        backend.with_code_index_mount(mount).spawn(&req)
    };

    match spawn_refusal(mount_a.clone(), false) {
        BackendLaunchResult::Refused(err) => {
            assert_eq!(err.reason_code, "outer_bubblewrap_unverified");
        }
        other => panic!("expected outer_bubblewrap_unverified refusal, got {other:?}"),
    }
    let mount_b = build_linux_code_index_mount(&paths_alpha, Some(SPACE_B)).unwrap();
    assert!(matches!(
        spawn_refusal(mount_b, true),
        BackendLaunchResult::Refused(_)
    ));
    let paths_beta = RepoIndexPaths::new(&data, PROJ_BETA).unwrap();
    let mount_beta = build_linux_code_index_mount(&paths_beta, None).unwrap();
    assert!(matches!(
        spawn_refusal(mount_beta, true),
        BackendLaunchResult::Refused(_)
    ));

    let (proc_live, cancel_live) = wefton_process::tree_supervision::native_tree_supervisor(false)
        .for_cancellation_run()
        .unwrap();
    let req_live = make_spawn_request(
        &data,
        &wt_a,
        &proj_alpha,
        "worker",
        SPACE_A,
        vec![TASK_ID.into()],
        cancel_live.reference(),
    );
    let inputs_live = build_launch_inputs(&req_live, &probe_dir, &wefton_bin, &wt_a, &state_dir);
    let mask_data = data.clone();
    let backend_live = with_launch_inputs(Arc::new(proc_live), inputs_live, None)
        .with_scope_limits(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                .unwrap(),
        )
        .with_work_ref("ci06-live-space")
        .with_verified_outer_boundary()
        .with_host_masks(Arc::new(move |_| {
            Ok(vec![HostMask {
                path: mask_data.clone(),
                directory: true,
                from: None,
            }])
        }))
        .with_code_index_mount(mount_a);

    let BackendLaunchResult::Started(started) = backend_live.spawn(&req_live) else {
        panic!("real outer-verified BubblewrapBackend launch failed");
    };
    assert!(backend_live.outer_bubblewrap_verified(&started));
    let mut child = backend_live
        .take_stdio(&req_live, &started.tree, &started.stdio_refs)
        .expect("take stdio");
    drop(child.stdin);
    let mut stdout_str = String::new();
    let mut stderr_str = String::new();
    child.stdout.read_to_string(&mut stdout_str).unwrap();
    child.stderr.read_to_string(&mut stderr_str).unwrap();
    assert!(
        stdout_str.contains("SPACE_PROBE_ALL_OK"),
        "real-space probe failed!\nstdout:\n{stdout_str}\nstderr:\n{stderr_str}"
    );
    assert!(stdout_str.contains("src/base.rs") && stdout_str.contains("base_alpha_fn"));
    assert!(
        stdout_str.contains("src/space_a_turn2.rs")
            && stdout_str.contains("\"source\":\"overlay\"")
    );
    assert!(!stdout_str.contains("src/space_b.rs"));
    assert!(
        stdout_str.contains("MCP_OUT=") && stdout_str.contains("space_a_only"),
        "in-space `wefton mcp` tools/call wefton_search failed!\nstdout:\n{stdout_str}\nstderr:\n{stderr_str}"
    );

    // 7. REAL CLI `wefton review promote` -> MUST update base `CURRENT` pointer!
    //    Import `wt_a`'s commit into `repo_alpha` as a suffixed integration ref, seed the
    //    batch receipt the batch promote path verifies, record a PASS review, and promote
    //    via the real `wefton review promote` CLI entry with --version.
    let batch_ref = "refs/heads/integration/alpha";
    run_git(
        &repo_alpha,
        &[
            "fetch",
            wt_a.to_str().unwrap(),
            &format!("refs/heads/{branch_a}:{batch_ref}"),
        ],
    );
    proj_store
        .update("tasks", TASK_ID, None, &mut |record| {
            let rev = JsonValue::Number(JsonNumber::Unsigned(1));
            record.fields.insert("state".into(), text("REPORTED"));
            record.fields.insert("tip".into(), text(&commit_a2));
            record
                .fields
                .insert("assignedBase".into(), text(&base_commit));
            record.fields.insert("reportRevision".into(), rev.clone());
            // The batch promotion asks every member for its passing checks.
            record.fields.insert(
                "runnerEvidence".into(),
                JsonValue::Object(BTreeMap::from([
                    ("reportRevision".into(), rev.clone()),
                    ("outcome".into(), text("passed")),
                ])),
            );
            let passed = |name: &str| {
                JsonValue::Object(BTreeMap::from([
                    ("name".into(), text(name)),
                    (
                        "exitCode".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                ]))
            };
            record.fields.insert(
                "checks".into(),
                JsonValue::Array(vec![passed("test"), passed("batch")]),
            );
            record.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                    ("id".into(), text("rev-1")),
                    ("verdict".into(), text("PASS")),
                    ("reportRevision".into(), rev),
                    ("reviewedOid".into(), text(&commit_a2)),
                ]))]),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    // Pin both unreviewed siblings for the promotion snapshot.
    for sibling in [TASK_ID_2, failed_index_task] {
        proj_store
            .update("tasks", sibling, None, &mut |record| {
                record
                    .fields
                    .insert("assignedBase".into(), text(&base_commit));
                Ok(Some(record.clone()))
            })
            .unwrap();
    }
    // Seed the verified batch input: project gate policy, worker allocation base,
    // a private-copy worktree clone for the import check, gate evidence log,
    // batch row, and queue row.
    let policy = serde_json::json!({"required_checks":["test"],"sandbox_checks":{"test":{"argv":["sh","test.sh"],"wall_s":300}}});
    let policy_fields =
        match wefton_storage::st_state_files::parse_json_text(&policy.to_string()).unwrap() {
            JsonValue::Object(fields) => fields,
            _ => panic!("fixture policy must be an object"),
        };
    state
        .store()
        .update("projects", &proj_alpha, None, &mut |record| {
            record
                .fields
                .insert("policy".into(), JsonValue::Object(policy_fields.clone()));
            record.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let agent_wt = data.join("worktrees").join(&proj_alpha).join(SPACE_A);
    run_git(
        &root,
        &[
            "clone",
            "--no-hardlinks",
            wt_a.to_str().unwrap(),
            agent_wt.to_str().unwrap(),
        ],
    );
    // The clone already carries `branch_a` (the source HEAD); pin it at the reviewed tip.
    run_git(&agent_wt, &["checkout", "-B", &branch_a, &commit_a2]);
    proj_store
        .update("agents", SPACE_A, None, &mut |record| {
            record.fields.insert("base".into(), text(&base_commit));
            record
                .fields
                .insert("worktree".into(), text(&agent_wt.to_string_lossy()));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let log = data.join("logs/verify").join("alpha.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "pass").unwrap();
    let log_digest = wefton_foundation::sha256_hex(b"pass");
    let check_plan = wefton_foundation::sha256_hex(
        format!(
            "{}:{}",
            std::env::consts::OS,
            wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(policy_fields.clone()))
        )
        .as_bytes(),
    );
    let batch_fields = match wefton_storage::st_state_files::parse_json_text(
        &serde_json::json!({
            "projectId": proj_alpha, "integrationRef": batch_ref, "state": "ready",
            "base": base_commit, "stackedTip": commit_a2,
            "members": [TASK_ID], "reviewedOids": [commit_a2], "memberBases": [base_commit],
            "gateRuns": 1, "resolutions": {},
            "snapshot": {"members": [[TASK_ID, "rev-1", base_commit, commit_a2, "REPORTED", 1, null, SPACE_A]],
                "generation": 0, "protected": [], "policyRevision": 1,
                "checkPlanDigest": check_plan, "queue": [format!("{TASK_ID}:1:false")]},
            "checks": [{"id": "test", "outcome": "passed", "tip": commit_a2, "attempts": 1,
                "evidence": [{"log": log, "complete": true, "success": true,
                    "infraError": false, "truncated": false, "digest": log_digest}]}]
        })
        .to_string(),
    )
    .unwrap()
    {
        JsonValue::Object(fields) => fields,
        _ => panic!("fixture batch must be an object"),
    };
    proj_store
        .insert(
            queue::BATCHES,
            &InsertRecord {
                id: "alpha".into(),
                fields: batch_fields,
            },
        )
        .unwrap();
    proj_store
        .insert(
            queue::QUEUE,
            &InsertRecord {
                id: TASK_ID.into(),
                fields: BTreeMap::from([
                    ("task".into(), text(TASK_ID)),
                    (
                        "sequence".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("priority".into(), JsonValue::Bool(false)),
                    ("projectId".into(), text(&proj_alpha)),
                ]),
            },
        )
        .unwrap();
    let batch_version = proj_store
        .get(queue::BATCHES, "alpha")
        .unwrap()
        .map(|row| row.version)
        .unwrap_or(0);
    let promote_out = run_wefton(
        &data,
        &repo_alpha,
        HUMAN,
        &[
            "review",
            "promote",
            "--project",
            &proj_alpha,
            "--task",
            TASK_ID,
            "--integration-ref",
            batch_ref,
            "--version",
            &batch_version.to_string(),
            "--expect-main",
            &base_commit,
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(
        promote_out.status.success(),
        "wefton review promote failed: {}",
        transcript(&promote_out)
    );
    // Restore the worker's real worktree for the post-promote lazy-repair step.
    proj_store
        .update("agents", SPACE_A, None, &mut |record| {
            record
                .fields
                .insert("worktree".into(), text(&wt_a.to_string_lossy()));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let updated_base = GenerationPointer::read_file(&paths_alpha.base_pointer_path()).unwrap();
    assert_eq!(
        updated_base.commit, commit_a2,
        "real `wefton review promote` must update base index CURRENT to promoted commit"
    );

    // 7b. Lazy repair through REAL installed CLI `wefton review assign` (NOT direct helper call):
    //     Remove `CURRENT` (simulating a missed base build) AND advance `wt_a` after promotion so
    //     `CURRENT-<space-a>` is both `base_behind` and stale; `wefton review assign` MUST lazily
    //     repair BOTH `CURRENT` (base) AND `CURRENT-<space-a>` (overlay)!
    fs::remove_file(paths_alpha.base_pointer_path()).unwrap();
    fs::write(
        wt_a.join("src/after_promote.rs"),
        "pub fn after_promote_fn() -> u32 { 404 }\n",
    )
    .unwrap();
    run_git(&wt_a, &["add", "."]);
    run_git(&wt_a, &["commit", "-m", "after promote"]);
    let commit_a3 = run_git(&wt_a, &["rev-parse", "HEAD"]);
    let assign_out = run_wefton(
        &data,
        &repo_alpha,
        HUMAN,
        &[
            "review",
            "assign",
            TASK_ID_2,
            "--project",
            &proj_alpha,
            "--reviewer",
            REVIEWER,
            "--override-diversity",
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(
        assign_out.status.success(),
        "wefton review assign failed: {}",
        transcript(&assign_out)
    );
    let repaired_base = GenerationPointer::read_file(&paths_alpha.base_pointer_path())
        .expect("real `wefton review assign` must lazily repair missing base CURRENT pointer");
    assert_eq!(repaired_base.commit, commit_a2);
    let repaired_ov =
        GenerationPointer::read_file(&paths_alpha.repo_dir.join(format!("CURRENT-{SPACE_A}")))
            .expect("repaired CURRENT-<space-a> must exist");
    assert_eq!(
        repaired_ov.base_commit.as_deref(),
        Some(commit_a2.as_str()),
        "real `wefton review assign` must lazily refresh base_behind overlay after promotion"
    );
    assert_eq!(
        repaired_ov.commit, commit_a3,
        "real `wefton review assign` must refresh space-a overlay to latest commit"
    );

    // 8. REAL CLI `wefton agent retire space-b` -> MUST discard space-b overlay cleanly!
    let retire_out = run_wefton(
        &data,
        &repo_alpha,
        HUMAN,
        &[
            "agent",
            "retire",
            SPACE_B,
            "--project",
            &proj_alpha,
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(
        retire_out.status.success(),
        "wefton agent retire failed: {}",
        transcript(&retire_out)
    );
    assert!(
        !paths_alpha
            .repo_dir
            .join(format!("CURRENT-{SPACE_B}"))
            .exists(),
        "real `wefton agent retire` must remove CURRENT-<space-b>"
    );
    assert!(
        !ov_b.db_path.exists(),
        "real `wefton agent retire` must remove space-b DB"
    );
    assert!(
        paths_alpha
            .repo_dir
            .join(format!("CURRENT-{SPACE_A}"))
            .is_file()
    );

    // Drop synchronously kills and waits for the batch child. Check its
    // PID as well as any CLI descendants scoped to this fixture.
    let pid = isolated_extractor
        .child_pid()
        .expect("active overlay parser");
    drop(isolated_extractor);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    let data_marker = data.to_string_lossy().into_owned();
    let root_marker = root.to_string_lossy().into_owned();
    let my_pid = std::process::id();
    let proc_dir = fs::read_dir("/proc").expect("must read /proc for zero_resident check");
    for entry in proc_dir {
        let entry = entry.expect("read /proc entry");
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let is_our_child = fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|s| s.rsplit_once(')').map(|(_, r)| r.to_owned()))
            .and_then(|r| r.split_whitespace().nth(1)?.parse::<u32>().ok())
            == Some(my_pid);
        if let Ok(cmdline) = fs::read(entry.path().join("cmdline")) {
            let joined = String::from_utf8_lossy(&cmdline).replace('\0', " ");
            let belongs_to_us =
                is_our_child || joined.contains(&data_marker) || joined.contains(&root_marker);
            assert!(
                !(belongs_to_us
                    && (joined.contains("--wefton-code-parse-child")
                        || (joined.contains("wefton") && joined.contains("index build")))),
                "resident code-index process still alive after shutdown: {joined}"
            );
        }
    }
}

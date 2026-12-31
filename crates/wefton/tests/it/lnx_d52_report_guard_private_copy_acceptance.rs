#![cfg(target_os = "linux")]
#![allow(dead_code, unused_imports)]
//! Every Linux write-mode COMPLETE report goes through the
//! production report path with the worker's REAL private Git copy.
//!
//! The production D31 copy code (`ProjectService::allocate_worker_worktree`
//! with runtime `openai.codex`) gives each worker a private copy whose
//! metadata lives inside the worktree itself (`<worktree>/.git`). The
//! report guard must accept that shape and still refuse a wrong copy, a
//! tracked change and a tip mismatch.

#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

use crate::harness::agent_rig::{Catalog, Res, git};
use std::{path::Path, sync::Arc, time::Duration};
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::{
    agents::{AgentService, SpawnRequest},
    compose::{self, BoundService, ServiceHandles, ServiceSlot},
    messages::MessageService,
    plugins::{ManifestEntry, PluginService, ProbeReport},
    projects::ProjectService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const P: &str = "project_0123456789abcdef0123456789abcdef";
const RUNTIME: &str = "openai.codex";
const WORKER_A: &str = "worker-a";
const WORKER_B: &str = "worker-b";

struct Ready;
impl PluginService for Ready {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        Ok(vec![ManifestEntry {
            id: "vendor.cli".into(),
            state: PluginState::Ready,
            path: None,
            plugin_version: "1".into(),
            digest: "digest".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: V::Object([("kind".into(), V::String("AgentRuntimePlugin".into()))].into()),
        }])
    }
    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        unreachable!()
    }
    fn probe(&self, _: &str) -> Res<ProbeReport> {
        unreachable!()
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    root: std::path::PathBuf,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    handles: Arc<ServiceHandles>,
}

impl Fixture {
    fn new() -> Self {
        use wefton_storage::{
            st_audit_log::{AuditLogOptions, open_audit_log},
            st_store::{FileStoreOptions, open_file_store, storage_state_ports},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = make_source_repo(&root);
        std::fs::create_dir(root.join("locks")).unwrap();
        std::fs::create_dir_all(root.join("copies").join("live")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_000_000,
        });
        let fs = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs.as_ref().clone()),
            Box::new(creds),
        ));
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: P.into(),
                    fields: [
                        ("name".into(), V::String(P.into())),
                        ("repo".into(), V::String(repo.to_str().unwrap().into())),
                        (
                            "createdAt".into(),
                            V::String("2026-01-01T00:00:00.000Z".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let unused = Arc::new(ports::RecordingExecution::default());
        let inputs = wefton_state_ports::compose::StateInputs {
            state: state.clone(),
            filesystem: fs,
            folder_guard: unused.clone(),
            token_issuer: unused.clone(),
            token_verifier: unused.clone(),
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: root.clone(),
        };
        let execution = wefton_execution_ports::compose::ExecutionInputs {
            retained_backend: None,
            process: Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            probe: unused.clone(),
            backend: Arc::new(wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend),
            verification_probe: None,
            registration: unused.clone(),
            http: unused.clone(),
            clock: Arc::new(wefton_process::clock::NativeClock),
            platform_scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "user".into(),
                data_dir_identity: root.to_string_lossy().into_owned(),
                project_id: None,
            },
            transports: vec![],
            status_exclusion: Arc::new(wefton_process::worktree_git::StatusExclusionAdapter),
            child_environment: std::env::vars().collect(),
            git_run: Arc::new(wefton_process::worktree_git::GitRunAdapter),
            runner_host: unused.clone(),
            os_events: unused.clone(),
            runtime_probe_inputs: unused,
        };
        let mut graph = compose::service_graph(2).unwrap();
        let handles = Arc::new(compose::service_handles(&graph));
        let owner = ports::graph_fixtures::owner();
        for (slot, service) in ports::graph_fixtures::bindings(&owner) {
            if !matches!(
                slot,
                ServiceSlot::Projects
                    | ServiceSlot::Agents
                    | ServiceSlot::Models
                    | ServiceSlot::Plugins
                    | ServiceSlot::Messages
                    | ServiceSlot::MessageRecovery
            ) {
                compose::bind_service(&handles, service).unwrap();
            }
        }
        compose::bind_service(&handles, BoundService::Models(Arc::new(Catalog))).unwrap();
        compose::bind_service(&handles, BoundService::Plugins(Arc::new(Ready))).unwrap();
        wefton_agents::agent_registry::construct(&inputs, &execution, &handles).unwrap();
        wefton_projects::project_store::construct(&inputs, &execution, &handles).unwrap();
        wefton_messages::msg_send::construct(&inputs, &execution, &handles).unwrap();
        compose::open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
        Self {
            _temp: temp,
            _graph: graph,
            root,
            state,
            handles,
        }
    }

    fn repo(&self) -> String {
        match self
            .state
            .store()
            .get("projects", P)
            .unwrap()
            .unwrap()
            .fields
            .get("repo")
        {
            Some(V::String(repo)) => repo.clone(),
            other => panic!("project repo: {other:?}"),
        }
    }

    fn copy(&self, name: &str) -> std::path::PathBuf {
        self.root.join("copies").join("live").join(name)
    }

    /// A REAL private copy made by the production D31 copy code.
    fn private_copy(&self, name: &str) -> std::path::PathBuf {
        let path = self.copy(name);
        let record = self
            .handles
            .allocate_worker_worktree(P, path.to_str().unwrap(), Some(name))
            .expect("production private copy");
        assert!(record.created, "copy must be new: {record:?}");
        assert_eq!(record.path, path.to_str().unwrap());
        let branch = wefton_projects::worktree_alloc::branch_name_for(Some(name), P).unwrap();
        assert_eq!(record.branch, Some(branch));
        let common = git_stdout(
            &path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        assert_eq!(
            common,
            path.join(".git").to_str().unwrap(),
            "private copy metadata must live inside the worktree"
        );
        path
    }

    fn spawn_worker(&self, name: &str, worktree: &Path) -> String {
        let made = self
            .handles
            .spawn_agent(&SpawnRequest {
                project_id: P.into(),
                role: "worker".into(),
                actor: "human:test".into(),
                runtime: None,
                parent: None,
                model: None,
                effort: None,
                worktree: Some(worktree.to_str().unwrap().into()),
                worktree_of: None,
                refs: vec![],
                options: vec![],
                no_create_worktree: true,
                purpose: None,
                name: Some(name.into()),
                task_class: None,
            })
            .expect("spawn worker");
        match made {
            V::Object(fields) => match fields.get("id") {
                Some(V::String(id)) => id.clone(),
                other => panic!("spawn id: {other:?}"),
            },
            other => panic!("spawn result: {other:?}"),
        }
    }

    fn assigned_task(&self, worker: &str) -> String {
        let task = self
            .handles
            .create_task(
                P,
                "human:test",
                "Do the change",
                &["done".to_string()],
                &[],
                Some(worker),
            )
            .expect("create task");
        match &task {
            V::Object(fields) => match (fields.get("id"), fields.get("state")) {
                (Some(V::String(id)), Some(V::String(state))) => {
                    assert_eq!(state, "ASSIGNED");
                    id.clone()
                }
                other => panic!("task id/state: {other:?}"),
            },
            other => panic!("task: {other:?}"),
        }
    }

    /// Worker-a with its own private copy and one open task. The single
    /// production entry the worker reply funnels through.
    fn setup(&self) -> (String, String, std::path::PathBuf) {
        let copy = self.private_copy(WORKER_A);
        let worker = self.spawn_worker(WORKER_A, &copy);
        let task = self.assigned_task(&worker);
        (worker, task, copy)
    }
}

fn make_source_repo(root: &Path) -> std::path::PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("base.txt"), "base").unwrap();
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "-qm",
            "base",
        ],
    );
    repo
}

fn git_stdout(worktree: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .args(args)
        .current_dir(worktree)
        .output()
        .expect("git command runs");
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        worktree.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn head(worktree: &Path) -> String {
    git_stdout(worktree, &["rev-parse", "--verify", "HEAD^{commit}"])
}

fn summary(task: &str, tip: &str) -> String {
    format!("finished\nTASK_REPORT {task}: COMPLETE tip={tip}\n")
}

fn result_text(value: &V, key: &str) -> String {
    match value {
        V::Object(fields) => match fields.get(key) {
            Some(V::String(value)) => value.clone(),
            other => panic!("{key}: {other:?}"),
        },
        other => panic!("result: {other:?}"),
    }
}

fn refuse(error: &WeftonError) -> (&str, String) {
    let code = match error.code {
        ErrorCode::Conflict => "Conflict",
        other => panic!("code: {other:?} {error:?}"),
    };
    let reason = match error.details.get("reason") {
        Some(V::String(reason)) => reason.clone(),
        other => panic!("reason: {other:?} {error:?}"),
    };
    (code, reason)
}

#[test]
fn real_iso_private_copy_complete_reaches_reported() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let text = summary(&task, &tip);
    assert_eq!(
        wefton_messages::task_lifecycle::complete_report_tip(
            &text,
            &task,
            wefton_messages::task_lifecycle::ReportScope::strict(),
        ),
        Some(tip.clone()),
        "the worker reply entry must parse the same tip"
    );
    let reported = f
        .handles
        .report_task(&task, &format!("agent:{worker}"), &[], &[], Some(&text))
        .expect("COMPLETE on a private copy reports");
    assert_eq!(result_text(&reported, "state"), "REPORTED");
    assert_eq!(
        f.handles
            .get_task(&task)
            .map(|row| result_text(&row, "state"))
            .unwrap(),
        "REPORTED"
    );
}

#[test]
fn real_iso_linked_worktree_at_the_recorded_path_is_not_a_private_copy() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let branch = wefton_projects::worktree_alloc::branch_name_for(Some(WORKER_A), P).unwrap();
    std::fs::remove_dir_all(&copy).unwrap();
    git(
        Path::new(&f.repo()),
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            copy.to_str().unwrap(),
            &tip,
        ],
    );
    // Same branch, same tip, clean tree: still refused, because the recorded
    // path hosts a worktree linked to the project repo, not the private copy.
    let error = f
        .handles
        .report_task(
            &task,
            &format!("agent:{worker}"),
            &[],
            &[],
            Some(&summary(&task, &tip)),
        )
        .unwrap_err();
    assert_eq!(refuse(&error), ("Conflict", "worktree_unconfirmed".into()));
}

#[test]
fn real_iso_leftfiles_tip_probe_distinguishes_a_new_commit_from_an_answer() {
    use wefton_feature_ports::messages::SeatCommitState;
    let f = Fixture::new();
    let (_, task, copy) = f.setup();
    let probe = || f.handles.seat_commit_state(&task).unwrap();
    assert_eq!(probe(), SeatCommitState::Unchanged(head(&copy)));
    let draft = copy.join("forgot.py");
    std::fs::write(&draft, "draft").unwrap();
    assert_eq!(probe(), SeatCommitState::UnknownOrDirty);
    std::fs::remove_file(&draft).unwrap();
    commit(&copy, &[("work.txt", Some("work"))]);
    std::fs::write(&draft, "draft").unwrap();
    assert_eq!(probe(), SeatCommitState::NewCommit(head(&copy)));
    git(&copy, &["add", "--", "forgot.py"]);
    assert_eq!(probe(), SeatCommitState::UnknownOrDirty);
}

#[test]
fn real_iso_dirty_private_copy_is_refused() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    std::fs::write(copy.join("staged.txt"), "draft").unwrap();
    git(&copy, &["add", "--", "staged.txt"]);
    let error = f
        .handles
        .report_task(
            &task,
            &format!("agent:{worker}"),
            &[],
            &[],
            Some(&summary(&task, &tip)),
        )
        .unwrap_err();
    assert_eq!(refuse(&error), ("Conflict", "worktree_dirty".into()));
}

#[test]
fn real_iso_mismatched_tip_is_noted_and_head_counts() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let reported = f
        .handles
        .report_task(
            &task,
            &format!("agent:{worker}"),
            &[],
            &[],
            Some(&summary(&task, &"0".repeat(40))),
        )
        .expect("a mismatched tip is noted, never refused");
    assert_eq!(result_text(&reported, "state"), "REPORTED");
    let row = f
        .state
        .project_store(P)
        .unwrap()
        .get("tasks", &task)
        .unwrap()
        .unwrap();
    let fields = &row.fields;
    assert_eq!(
        fields.get("tip"),
        Some(&V::String(tip.clone())),
        "{fields:?}"
    );
    let summary = match fields.get("summary") {
        Some(V::String(summary)) => summary.clone(),
        other => panic!("stored summary: {other:?}"),
    };
    assert!(
        summary.contains(&"0".repeat(40)) && summary.contains(&format!("tip={tip}")),
        "the wrong claim is noted and HEAD counts: {summary}"
    );
}

#[test]
fn real_iso_another_workers_copy_is_refused_for_this_assignee() {
    let f = Fixture::new();
    let (worker, task, copy_a) = f.setup();
    let copy_b = f.private_copy(WORKER_B);
    let tip_b = head(&copy_b);
    std::fs::remove_dir_all(&copy_a).unwrap();
    std::fs::rename(&copy_b, &copy_a).unwrap();
    // The recorded path now hosts worker-b's private copy: same shape, but
    // the branch is another task's assigned branch.
    let error = f
        .handles
        .report_task(
            &task,
            &format!("agent:{worker}"),
            &[],
            &[],
            Some(&summary(&task, &tip_b)),
        )
        .unwrap_err();
    assert_eq!(
        refuse(&error),
        ("Conflict", "worktree_branch_mismatch".into())
    );
}

#[test]
fn muse_worker_has_private_git_metadata_for_the_report_guard() {
    let f = Fixture::new();
    let path = f.copy("muse-worker");
    f.handles
        .allocate_worker_worktree(P, path.to_str().unwrap(), Some("muse-worker"))
        .unwrap();
    assert!(path.join(".git").is_dir());
    assert_eq!(
        git_stdout(&path, &["rev-parse", "--absolute-git-dir"]),
        path.join(".git").to_str().unwrap()
    );
}

#[path = "lnx_gittrust_hostile.rs"]
mod hostile;

/// Settings a worker can write into its own copy that name a program.
fn plant_filter(copy: &Path, marker: &Path) {
    let command = format!("sh -c 'echo ran > {}; cat'", marker.display());
    // Fixture setup by plain host git: confined git keeps the
    // instruction entries read-only.
    let _ = git_stdout(copy, &["config", "filter.planted.clean", &command]);
    std::fs::write(copy.join(".gitattributes"), "* filter=planted\n").unwrap();
    // A changed stat makes git read the tracked file again.
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(copy.join("base.txt"), "base").unwrap();
}

#[test]
fn real_iso_gittrust_report_runs_nothing_named_by_the_copy() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    plant_filter(&copy, &marker);
    let _ = f.handles.report_task(
        &task,
        &format!("agent:{worker}"),
        &[],
        &[],
        Some(&summary(&task, &tip)),
    );
    assert!(
        !marker.exists(),
        "a program named by the copy ran on the host"
    );
}

/// One repository setting of each kind that can name a program or pull in
/// further settings. `{run}` is a command that leaves a marker.
const PLANTED_SETTINGS: &[(&str, &str)] = &[
    ("filter.clean", "[filter \"planted\"]\n\tclean = {run}\n"),
    (
        "filter.process",
        "[filter \"planted\"]\n\tprocess = {run}\n\trequired = true\n",
    ),
    ("core.fsmonitor", "[core]\n\tfsmonitor = {run}\n"),
    ("core.hooksPath", "[core]\n\thooksPath = .planted-hooks\n"),
    ("core.sshCommand", "[core]\n\tsshCommand = {run}\n"),
    (
        "core.pager",
        "[core]\n\tpager = {run}\n[pager]\n\tstatus = true\n",
    ),
    ("core.editor", "[core]\n\teditor = {run}\n"),
    ("diff.external", "[diff]\n\texternal = {run}\n"),
    ("textconv", "[diff \"planted\"]\n\ttextconv = {run}\n"),
    ("merge driver", "[merge \"planted\"]\n\tdriver = {run}\n"),
    ("include", "[include]\n\tpath = planted-include\n"),
    (
        "includeIf",
        "[includeIf \"gitdir:**\"]\n\tpath = planted-include\n",
    ),
    (
        "alias",
        "[alias]\n\tstatus = !{run}\n\trev-parse = !{run}\n",
    ),
    ("credential helper", "[credential]\n\thelper = !{run}\n"),
    ("url rewrite", "[url \"ext::{run} \"]\n\tinsteadOf = /\n"),
    (
        "submodule",
        "[submodule]\n\trecurse = true\n[diff]\n\tsubmodule = diff\n[status]\n\tsubmoduleSummary = true\n",
    ),
    ("config.worktree", "[extensions]\n\tworktreeConfig = true\n"),
];

fn planted_run(marker: &Path) -> String {
    format!("\"sh -c 'echo ran > {}; cat'\"", marker.display())
}

/// Writes one kind of setting into the copy, next to every file that selects it.
fn plant(copy: &Path, original: &str, setting: &str, run: &str) {
    let filter = format!("[filter \"planted\"]\n\tclean = {run}\n");
    let text = setting.replace("{run}", run);
    let git_dir = copy.join(".git");
    std::fs::write(git_dir.join("config"), format!("{original}\n{text}")).unwrap();
    std::fs::write(git_dir.join("planted-include"), &filter).unwrap();
    std::fs::write(git_dir.join("config.worktree"), &filter).unwrap();
    std::fs::create_dir_all(git_dir.join("info")).unwrap();
    std::fs::write(
        git_dir.join("info/attributes"),
        "* filter=planted diff=planted merge=planted\n",
    )
    .unwrap();
    let hooks = copy.join(".planted-hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in ["post-index-change", "reference-transaction"] {
        let script = hooks.join(hook);
        std::fs::write(&script, format!("#!/bin/sh\n{}\n", run.trim_matches('"'))).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
}

/// Reports the task from a copy that stays dirty, so every call reads it again.
fn report_dirty_copy(f: &Fixture, worker: &str, task: &str, copy: &Path, tip: &str) {
    // A changed stat makes git read the tracked file again.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(copy.join("base.txt"), "tracked draft").unwrap();
    let _ = f.handles.report_task(
        task,
        &format!("agent:{worker}"),
        &[],
        &[],
        Some(&summary(task, tip)),
    );
}

#[test]
fn real_iso_gittrust_no_kind_of_setting_runs_on_the_host() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let outside = tempfile::tempdir().unwrap();
    let original = std::fs::read_to_string(copy.join(".git/config")).unwrap();
    for (kind, setting) in PLANTED_SETTINGS {
        let marker = outside.path().join(kind.replace(' ', "-"));
        plant(&copy, &original, setting, &planted_run(&marker));
        report_dirty_copy(&f, &worker, &task, &copy, &tip);
        assert!(
            !marker.exists(),
            "{kind}: a program named by the copy ran on the host"
        );
    }
}

#[test]
fn real_iso_gittrust_redirected_git_folders_run_nothing() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    let original = std::fs::read_to_string(copy.join(".git/config")).unwrap();
    plant(
        &copy,
        &original,
        PLANTED_SETTINGS[0].1,
        &planted_run(&marker),
    );

    // Alternates that lead to another repository's objects.
    std::fs::create_dir_all(copy.join(".git/objects/info")).unwrap();
    std::fs::write(
        copy.join(".git/objects/info/alternates"),
        format!("{}/.git/objects\n", f.repo()),
    )
    .unwrap();
    report_dirty_copy(&f, &worker, &task, &copy, &tip);
    assert!(!marker.exists(), "alternates");

    // A nested repository recorded as a submodule, with settings of its own.
    let nested = copy.join("nested");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    std::fs::write(nested.join("a"), "a").unwrap();
    git(&nested, &["add", "a"]);
    git(
        &nested,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.test",
            "commit",
            "-qm",
            "n",
        ],
    );
    // Fixture setup stages `nested` while filter.planted.clean stays neutralized.
    git(
        &copy,
        &["-c", "filter.planted.required=false", "add", "nested"],
    );
    let nested_original = std::fs::read_to_string(nested.join(".git/config")).unwrap();
    plant(
        &nested,
        &nested_original,
        PLANTED_SETTINGS[0].1,
        &planted_run(&marker),
    );
    std::fs::write(nested.join("a"), "a").unwrap();
    report_dirty_copy(&f, &worker, &task, &copy, &tip);
    assert!(!marker.exists(), "submodule");

    // `.git` as a file that points at a folder elsewhere in the copy, then outside it.
    std::fs::rename(copy.join(".git"), copy.join("moved")).unwrap();
    std::fs::write(copy.join(".git"), "gitdir: moved\n").unwrap();
    report_dirty_copy(&f, &worker, &task, &copy, &tip);
    assert!(!marker.exists(), "git file inside");
    std::fs::write(copy.join(".git"), format!("gitdir: {}/.git\n", f.repo())).unwrap();
    report_dirty_copy(&f, &worker, &task, &copy, &tip);
    assert!(!marker.exists(), "git file outside");

    // Toolchain and cargo settings are never obeyed by a report.
    std::fs::create_dir_all(copy.join(".cargo")).unwrap();
    std::fs::write(
        copy.join(".cargo/config.toml"),
        format!("[build]\nrustc-wrapper = \"{}\"\n", marker.display()),
    )
    .unwrap();
    std::fs::write(
        copy.join("rust-toolchain.toml"),
        "[toolchain]\npath = \"tools\"\n",
    )
    .unwrap();
    report_dirty_copy(&f, &worker, &task, &copy, &tip);
    assert!(!marker.exists(), "build settings");
}

#[test]
fn real_iso_gittrust_settings_rewritten_during_the_call_run_nothing() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    let original = std::fs::read_to_string(copy.join(".git/config")).unwrap();
    let run = planted_run(&marker);
    plant(&copy, &original, PLANTED_SETTINGS[0].1, &run);
    let planted = std::fs::read_to_string(copy.join(".git/config")).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let stop = stop.clone();
        let config = copy.join(".git/config");
        let next = copy.join(".git/config.next");
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for text in [&original, &planted] {
                    let _ = std::fs::write(&next, text);
                    let _ = std::fs::rename(&next, &config);
                }
            }
        })
    };
    for _ in 0..10 {
        report_dirty_copy(&f, &worker, &task, &copy, &tip);
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    assert!(!marker.exists(), "a rewritten setting ran on the host");
}

/// The calls a review makes: they show content, which text converters and
/// external diff programs would otherwise take over.
#[test]
fn real_iso_gittrust_review_reads_run_nothing_on_the_host() {
    use wefton_execution_ports::process::GitRunPort;
    let f = Fixture::new();
    let (_, _, copy) = f.setup();
    let outside = tempfile::tempdir().unwrap();
    let original = std::fs::read_to_string(copy.join(".git/config")).unwrap();
    std::fs::write(copy.join("base.txt"), "changed").unwrap();
    for (kind, setting) in PLANTED_SETTINGS {
        let marker = outside.path().join(kind.replace(' ', "-"));
        plant(&copy, &original, setting, &planted_run(&marker));
        for args in [
            &["diff", "HEAD", "--"][..],
            &["diff", "--name-only", "HEAD", "--"][..],
            &["show", "HEAD"][..],
            &["log", "-p", "-1"][..],
            &["archive", "--format=tar", "HEAD"][..],
            &["ls-files", "-v", "-z"][..],
            &["for-each-ref"][..],
        ] {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
            let _ = wefton_process::worktree_git::GitRunAdapter.run_git(
                &copy,
                &args,
                &Default::default(),
                None,
                &fresh,
            );
            assert!(!marker.exists(), "{kind} {args:?}: ran on the host");
        }
    }
}

/// The read a launch replay makes of a worker copy.
#[test]
fn real_iso_gittrust_replay_read_runs_nothing_on_the_host() {
    use wefton_execution_ports::process::GitRunPort;
    let f = Fixture::new();
    let (_, _, copy) = f.setup();
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    plant_filter(&copy, &marker);
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let _ = wefton_process::worktree_git::GitRunAdapter.clean_head_for_replay(&copy, &fresh);
    assert!(
        !marker.exists(),
        "a program named by the copy ran on the host"
    );
}

/// Commit `files` of a checkout; `None` removes one.
fn commit(at: &Path, files: &[(&str, Option<&str>)]) {
    for (path, text) in files {
        let path = at.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        match text {
            Some(text) => std::fs::write(&path, text).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
    }
    git(at, &["add", "-A"]);
    git(
        at,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "-qm",
            "work",
        ],
    );
}

#[test]
fn real_iso_report_refuses_a_change_of_a_hidden_file_and_takes_a_new_one() {
    for change in [Some("{\"mcpServers\":{}}"), None] {
        let f = Fixture::new();
        commit(Path::new(&f.repo()), &[(".mcp.json", Some("{}"))]);
        let (worker, task, copy) = f.setup();
        commit(&copy, &[(".mcp.json", change)]);
        let tip = head(&copy);
        let error = f
            .handles
            .report_task(
                &task,
                &format!("agent:{worker}"),
                &[],
                &[],
                Some(&summary(&task, &tip)),
            )
            .expect_err("a hidden file was changed or deleted");
        assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&V::String("report_changes_hidden".into()))
        );
        for part in [".mcp.json", "git reset", "回報被拒絕"] {
            assert!(error.message.contains(part), "{part}: {}", error.message);
        }
        // The same commit again: refused again, and the leader has heard of it once.
        let again = f.handles.report_task(
            &task,
            &format!("agent:{worker}"),
            &[],
            &[],
            Some(&summary(&task, &tip)),
        );
        assert!(again.is_err());
        let store = f.state.project_store(P).unwrap();
        let (told, _) = wefton_state_ports::leader_inbox::peek(store, P);
        let told: Vec<_> = told
            .iter()
            .filter(|notice| notice.kind == "report_changes_hidden")
            .collect();
        assert_eq!(told.len(), 1, "{}", told.len());
        assert!(told[0].text.contains(".mcp.json"), "{}", told[0].text);
    }
    let f = Fixture::new();
    commit(Path::new(&f.repo()), &[(".mcp.json", Some("{}"))]);
    let (worker, task, copy) = f.setup();
    commit(
        &copy,
        &[
            (".claude/settings.json", Some("{}")),
            ("base.txt", Some("changed")),
        ],
    );
    let tip = head(&copy);
    f.handles
        .report_task(
            &task,
            &format!("agent:{worker}"),
            &[],
            &[],
            Some(&summary(&task, &tip)),
        )
        .expect("a new file at a protected place is an ordinary change");
}

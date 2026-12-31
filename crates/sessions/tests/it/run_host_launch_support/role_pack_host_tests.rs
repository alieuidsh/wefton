use super::*;

#[path = "role_pack_brief_paths.rs"]
mod brief_paths;
#[path = "role_pack_host_tests/reviewer_brief_pack_tests.rs"]
mod reviewer_brief_pack_tests;
#[path = "role_pack_host_tests/role_pack_content_tests.rs"]
mod role_pack_content_tests;
#[path = "role_pack_host_tests/rootpack_measure.rs"]
mod rootpack_measure;

fn review_copy_dir() -> String {
    std::env::temp_dir()
        .join("wefton-review-copy")
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn review_rig() -> Rig {
    let rig = build_rig_with_retained(false, true);
    seed_review_state(&rig);
    rig
}

pub(crate) fn review_rig_for_runtime(runtime_id: &'static str) -> Rig {
    let rig = build_rig_impl_with_l1(
        false,
        false,
        true,
        None,
        rig_recovery::default_resources(),
        Fake,
        runtime_id,
        false,
        None,
        None,
        None,
    );
    seed_review_state(&rig);
    rig
}

pub(crate) fn review_rig_with_mods() -> Rig {
    let rig = build_rig_with_retained_and_mods();
    seed_review_state(&rig);
    rig
}

fn seed_review_state(rig: &Rig) {
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    let text = |s: &str| JsonValue::String(s.into());
    let n = JsonValue::Number(JsonNumber::Unsigned(1));
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.extend([
                ("message_id".into(), text("m1")),
                ("to".into(), text("a1")),
                ("type".into(), text("REVIEW_REQUEST")),
                ("task_id".into(), text("t1")),
                (
                    "body".into(),
                    JsonValue::Object(
                        [
                            ("text".into(), text("assembled prompt")),
                            ("kind".into(), text("review_request")),
                            ("taskId".into(), text("t1")),
                            ("reportRevision".into(), n.clone()),
                            ("assigneeAgentId".into(), text("engineer1")),
                            ("worktree".into(), text("/worker/tree")),
                            ("reportSummary".into(), text("TASK_REPORT t1: complete")),
                        ]
                        .into(),
                    ),
                ),
            ]);
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("reviewerAgentId".into(), text("a1")),
                    ("assignee".into(), text("engineer1")),
                    ("summary".into(), text("TASK_REPORT t1: complete")),
                    ("base".into(), text("base-sha")),
                    ("tip".into(), text("tip-sha")),
                    ("tier".into(), text("T2")),
                    (
                        "reworkRound".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("reviewRequestMessageId".into(), text("m1")),
                    ("reportRevision".into(), n.clone()),
                    (
                        "reviewCopy".into(),
                        JsonValue::Object(
                            [
                                ("reviewerAgentId".into(), text("a1")),
                                ("reportRevision".into(), n),
                                ("dir".into(), text(&review_copy_dir())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "runs",
            &InsertRecord {
                id: "run1".into(),
                fields: [
                    ("runId".into(), text("run1")),
                    ("projectId".into(), text("p1")),
                    ("agentId".into(), text("a1")),
                    ("status".into(), text("queued")),
                    ("requestMessageId".into(), text("m1")),
                ]
                .into(),
            },
        )
        .unwrap();
}

pub(crate) fn run(rig: &Rig, id: &str, write: bool) -> String {
    let mut request = step_request("human:test");
    request.run_id = Some(id.into());
    request.write = write;
    let result = rig.session.run_host(&request);
    assert!(result.is_ok(), "{result:?}");
    rig.transport
        .sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .text
        .clone()
}

fn seed_worker_diff_file(rig: &Rig, bytes: Vec<u8>) {
    let path = "/tmp/worker-review.diff";
    rig.fs.files.lock().unwrap().insert(path.into(), bytes);
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                panic!("message body")
            };
            body.insert("workerDiffFile".into(), JsonValue::String(path.into()));
            Ok(None)
        })
        .unwrap();
}

fn seed_closed_task(rig: &Rig, id: &str, description: &str) {
    let text = |s: &str| JsonValue::String(s.into());
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("state".into(), text("DONE")),
                    ("title".into(), text(&format!("order {id}"))),
                    ("description".into(), text(description)),
                    ("assignee".into(), text("worker-1")),
                    ("tier".into(), text("T1")),
                    (
                        "reworkRound".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                    ("updatedAt".into(), text("2026-01-01")),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn pack_field_lines<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    let mut lines = Vec::new();
    let mut take = false;
    for line in text.lines() {
        if take {
            if let Some(rest) = line.strip_prefix("  ") {
                lines.push(rest);
                continue;
            }
            break;
        }
        if let Some(rest) = line.strip_prefix(&format!("{key}:")) {
            lines.push(rest.trim_start());
            take = true;
        }
    }
    lines
}

fn shell_git(repo: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git runs on the build host");
    assert!(status.success(), "git {args:?} failed");
}

fn shell_git_output(repo: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs on the build host");
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn range_repo(commits: &[&[(&str, &str)]]) -> (wefton_testkit::TempDir, String, String) {
    let dir = wefton_testkit::TempDir::new("wefton-pack2-g2");
    shell_git(&dir, &["init", "-b", "main"]);
    shell_git(&dir, &["config", "user.email", "t@t"]);
    shell_git(&dir, &["config", "user.name", "t"]);
    let mut shas = Vec::new();
    for (index, files) in commits.iter().enumerate() {
        for (name, content) in *files {
            std::fs::write(dir.join(name), content).expect("write file");
        }
        shell_git(&dir, &["add", "-A"]);
        shell_git(&dir, &["commit", "-m", &format!("c{index}")]);
        shas.push(shell_git_output(&dir, &["rev-parse", "HEAD"]));
    }
    let base = shas.first().expect("at least one commit").clone();
    let tip = shas.last().expect("at least one commit").clone();
    assert_eq!(shell_git_output(&dir, &["status", "--porcelain"]), "");
    (dir, base, tip)
}

struct FailGit;
impl wefton_execution_ports::process::GitRunPort for FailGit {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &std::collections::BTreeMap<String, String>,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "failing git fixture".into(),
            details: Default::default(),
        })
    }
}

/// Runs a command with its input given.
fn fed(
    mut command: std::process::Command,
    input: Option<&[u8]>,
) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    let Some(input) = input else {
        return command.output();
    };
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("git stdin");
    let given = input.to_vec();
    let feed = std::thread::spawn(move || {
        let _ = stdin.write_all(&given);
    });
    let out = child.wait_with_output();
    let _ = feed.join();
    out
}

struct ShellGit;
impl wefton_execution_ports::process::GitRunPort for ShellGit {
    fn run_git(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
        input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut command = std::process::Command::new("git");
        command
            .current_dir(cwd)
            .args(args)
            .envs(env)
            .env("GIT_CONFIG_NOSYSTEM", "1");
        let output =
            fed(command, input).map_err(|error| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: format!("git spawn failed: {error}"),
                details: Default::default(),
            })?;
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

macro_rules! g2_unsupported {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused fixture operation".into(), details: Default::default(), }) })* };
}

pub(super) struct G2Models;
impl wefton_feature_ports::models::ModelService for G2Models {
    fn catalog(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::models::CatalogEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Vec::new())
    }
    fn spawn_model_policy(
        &self,
    ) -> Result<
        wefton_feature_ports::models::SpawnModelPolicy,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: Vec::new(),
            assignments: std::collections::BTreeMap::new(),
        })
    }
    g2_unsupported! {
    fn provider_identity(_provider_id: &str) -> Result<wefton_feature_ports::models::CatalogEntry, wefton_foundation::core_error::WeftonError>;
    fn route(_model_id: &str) -> Result<wefton_feature_ports::models::RoutePolicy, wefton_foundation::core_error::WeftonError>;
    fn cost_policy() -> Result<wefton_feature_ports::models::CostPolicy, wefton_foundation::core_error::WeftonError>;
    fn sync(_request: &wefton_feature_ports::models::SyncRequest) -> Result<wefton_feature_ports::models::ModelSyncSummary, wefton_foundation::core_error::WeftonError>;
    fn model_policy(_project_id: Option<&str>) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    }
}

struct G2Plugins;
impl wefton_feature_ports::plugins::PluginService for G2Plugins {
    // No plugins in this rig: no vendor works, so the review-vendor
    // decision sees unknown seats only.
    fn manifest_inventory(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::plugins::ManifestEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Vec::new())
    }
    g2_unsupported! {
    fn approve(_plugin_id: &str) -> Result<wefton_feature_ports::plugins::ManifestEntry, wefton_foundation::core_error::WeftonError>;
    fn probe(_plugin_id: &str) -> Result<wefton_feature_ports::plugins::ProbeReport, wefton_foundation::core_error::WeftonError>;
    }
}

#[path = "../../../../review/tests/it/review_copy_fakes.rs"]
mod review_copy_fakes;

struct ArchiveState(Arc<run_host_launch_support::State>);

impl StatePorts for ArchiveState {
    fn store(&self) -> &dyn StorePort {
        self.0.store()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.0.project_store(project)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &review_copy_fakes::FakeFilesystem
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
}

fn assigned_pack(
    repo: &std::path::Path,
    base: Option<&str>,
    tip: Option<&str>,
    git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> (String, JsonValue) {
    let worktree = repo.to_string_lossy().into_owned();
    let rig = build_rig_with_retained(false, true);
    let text = |s: &str| JsonValue::String(s.into());
    let agent = |role: &str, vendor: &str, status: &str| {
        JsonValue::Object(
            [
                ("projectId".into(), text("p1")),
                ("role".into(), text(role)),
                ("status".into(), text(status)),
                ("vendor".into(), text(vendor)),
                ("modelId".into(), text("model1")),
                ("runtimePluginId".into(), text("rt")),
            ]
            .into(),
        )
    };
    let mut worker = agent("worker", "openai", "IDLE");
    if let JsonValue::Object(fields) = &mut worker {
        fields.insert("worktree".into(), text(&worktree));
    }
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-1".into(),
                fields: match worker {
                    JsonValue::Object(f) => f,
                    _ => unreachable!(),
                },
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: match agent("reviewer", "anthropic", "IDLE") {
                    JsonValue::Object(f) => f,
                    _ => unreachable!(),
                },
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "lead-1".into(),
                fields: match agent("leader", "openai", "IDLE") {
                    JsonValue::Object(f) => f,
                    _ => unreachable!(),
                },
            },
        )
        .unwrap();
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [(
                    "policy".into(),
                    JsonValue::Object(
                        [(
                            "review".into(),
                            JsonValue::Object([("diversity".into(), text("off"))].into()),
                        )]
                        .into(),
                    ),
                )]
                .into(),
            },
        )
        .unwrap();
    let n = JsonValue::Number(JsonNumber::Unsigned(1));
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t9".into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("creator".into(), text("lead-1")),
                    ("assignee".into(), text("worker-1")),
                    ("state".into(), text("REPORTED")),
                    ("reportRevision".into(), n),
                    ("tier".into(), text("T2")),
                    ("summary".into(), text("TASK_REPORT t9: done")),
                ]
                .into(),
            },
        )
        .unwrap();
    if let (Some(base), Some(tip)) = (base, tip) {
        let (base, tip) = (base.to_string(), tip.to_string());
        rig.state
            .project
            .update("tasks", "t9", None, &mut |row| {
                row.fields.insert("base".into(), text(&base));
                row.fields.insert("tip".into(), text(&tip));
                Ok(None)
            })
            .unwrap();
    }
    let data = rig.state.data_dir.path();
    review_copy_fakes::pin_data_root(data);
    let archive = Arc::new(ArchiveState(rig.state.clone()));
    let copies = Arc::new(
        wefton_review::review_copy::archive_copy::review_copies_with_git(
            archive.clone(),
            "p1".into(),
            Arc::new(FixedClock::default()),
            Arc::new(ShellGit),
        ),
    );
    let coordinator = wefton_review::review_assign::review_coordinator(
        archive,
        rig.agents.clone(),
        rig.owner.clone(),
        copies.clone(),
        Arc::new(G2Models),
        Arc::new(G2Plugins),
        Arc::new(FixedClock::default()),
        git,
        std::sync::Arc::new(wefton_testkit::sign_in::NobodySignedOut),
    );
    let outcome = wefton_review::review_assign::assign_review(
        &coordinator,
        &wefton_review::review_assign::AssignRequest {
            task_id: "t9".into(),
            actor: "human:test".into(),
            reviewer_agent_id: "a1".into(),
            focus: None,
            override_diversity: false,
            audit_of: None,
            exact_reviewer: false,
        },
    )
    .expect("production assignment succeeds");
    let request = outcome.review_request.expect("review request sent");
    assert!(!request.message_id.is_empty());
    let envelope = rig
        .owner
        .sent
        .lock()
        .unwrap()
        .iter()
        .find(|sent| sent.task_id.as_deref() == Some("t9"))
        .expect("review request envelope captured")
        .clone();
    let body = JsonValue::Object(envelope.body);
    let returned_body = body.clone();
    let JsonValue::Object(replacement) = body else {
        unreachable!();
    };
    let mut replacement = Some(replacement);

    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.insert("message_id".into(), text("m1"));
            row.fields.insert("task_id".into(), text("t9"));
            row.fields.insert("to".into(), text("a1"));
            row.fields.insert("type".into(), text("REVIEW_REQUEST"));
            if let Some(JsonValue::Object(message_body)) = row.fields.get_mut("body") {
                *message_body = replacement.take().expect("body set once");
            }
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .update("tasks", "t9", None, &mut |row| {
            row.fields
                .insert("reviewRequestMessageId".into(), text("m1"));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "runs",
            &InsertRecord {
                id: "run1".into(),
                fields: [
                    ("runId".into(), text("run1")),
                    ("projectId".into(), text("p1")),
                    ("agentId".into(), text("a1")),
                    ("status".into(), text("queued")),
                    ("requestMessageId".into(), text("m1")),
                ]
                .into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    let pack = run(&rig, "run1", false);
    wefton_review::review_copy::expire_review_copy(
        &copies,
        "t9",
        wefton_review::review_copy::CopyRemovalReason::Cancel,
        None,
    )
    .expect("release the fixture review copy");
    std::fs::remove_dir(data.join("review-copies")).expect("remove the empty copy root");
    (pack, returned_body)
}

fn changed_paths(body: &JsonValue) -> Vec<String> {
    match body {
        JsonValue::Object(fields) => match fields.get("changedFiles") {
            Some(JsonValue::Object(record)) => match record.get("paths") {
                Some(JsonValue::Array(paths)) => paths
                    .iter()
                    .filter_map(|path| match path {
                        JsonValue::String(path) => Some(path.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => panic!("changedFiles has no paths: {body:?}"),
            },
            _ => panic!("envelope carries no changedFiles: {body:?}"),
        },
        _ => panic!("envelope body is not an object"),
    }
}

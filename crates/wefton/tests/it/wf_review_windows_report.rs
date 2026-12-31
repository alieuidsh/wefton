//! Windows: reports sealed the way the product seals them.
//!
//! On Windows a review reads only the sealed candidate of the exact report it
//! reviews (`review_copy/windows_candidate.rs`): a candidate ref in the project
//! repository, a closed writer run that names it, and the task's
//! `winCandidate` witness written by the report itself.
//!
//! In the product the writer works in its own Windows job, the job's close
//! records the closed writer run, and a restricted collector imports the
//! writer's commit under the candidate ref. This fixture stands in for those
//! two steps only: it records the closed writer run with the fields the job's
//! close records, and imports the writer commit under the candidate ref.
//! Everything else is the product: the project's writer allocation, the
//! report through the task lifecycle's native report path (which binds the
//! witness to the task), the Git closure the candidate opener runs, and every
//! later command through the installed CLI with its own candidate opener and
//! native report owner.

use super::*;
use std::sync::Arc;
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_messages::task_lifecycle::{
    CandidateCollectionError, CandidateLease, CandidateScope, CandidateWitness, NativeReportGit,
};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

/// On Windows one worker holds one writer run at a time, so the second
/// reported task belongs to a second worker of the same model and vendor.
pub(super) const AUTHOR_FAIL: &str = "agent_0000000000000000000000000000bb08";

fn path(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn host_git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .args([
            "-c",
            "user.email=wf-review@example.invalid",
            "-c",
            "user.name=wf-review",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .expect("git spawn");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "the fixture could not seal this report".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

// Git closure -----------------------------------------------------------------

fn git_location() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("ProgramFiles").unwrap());
    ["ucrt64", "mingw64"]
        .into_iter()
        .map(|abi| root.join("Git").join(abi).join("bin/git.exe"))
        .find(|path| path.is_file())
        .expect("Git for Windows must be installed")
}

fn imported_images(image: &Path, local_bin: &Path) -> Vec<PathBuf> {
    let bytes = std::fs::read(image).unwrap();
    let u16_at = |offset: usize| u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap());
    let u32_at = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let pe = u32_at(0x3c) as usize;
    assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
    let sections = u16_at(pe + 6) as usize;
    let opt_size = u16_at(pe + 20) as usize;
    let opt = pe + 24;
    let directory = match u16_at(opt) {
        0x10b => opt + 96,
        0x20b => opt + 112,
        _ => panic!("unsupported PE image in the Git installation"),
    };
    let section_table = opt + opt_size;
    let file_offset = |rva: u32| {
        (0..sections)
            .find_map(|index| {
                let section = section_table + index * 40;
                let relative = rva.checked_sub(u32_at(section + 12))?;
                (relative < u32_at(section + 16))
                    .then(|| (relative + u32_at(section + 20)) as usize)
            })
            .unwrap()
    };
    let imports = u32_at(directory + 8);
    if imports == 0 {
        return Vec::new();
    }
    let start = file_offset(imports);
    let max = (u32_at(directory + 12) as usize / 20).min(256);
    let mut found = Vec::new();
    for entry in 0..max {
        let name = u32_at(start + entry * 20 + 12);
        if name == 0 {
            break;
        }
        let at = file_offset(name);
        let end = bytes[at..].iter().take(256).position(|b| *b == 0).unwrap();
        let name = std::str::from_utf8(&bytes[at..at + end]).unwrap();
        let dep = local_bin.join(name);
        if dep.is_file() {
            found.push(dep);
        }
    }
    found
}

/// The pinned Git installation the candidate opener runs: a host-only
/// `windows-candidate` directory under the data root with `git-closure.json`
/// naming every image by digest.
fn install_git_closure(data: &Path) {
    let git = git_location();
    wefton_isolation_backends::win_mxc_os::create_host_only_directory(data, "windows-candidate")
        .unwrap();
    let root = data.join("windows-candidate");
    let upstream = git.parent().unwrap();
    let upload = [
        upstream.join("git-upload-pack.exe"),
        upstream
            .parent()
            .unwrap()
            .join("libexec/git-core/git-upload-pack.exe"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .unwrap_or_else(|| git.clone());
    let mut native = std::collections::VecDeque::from([git.clone()]);
    native.extend(imported_images(&upload, upstream));
    let shell = upstream.parent().unwrap().parent().unwrap().join("usr/bin");
    let mut images = Vec::new();
    for (subdir, upstream, mut pending) in [
        ("bin", upstream, native),
        (
            "usr/bin",
            shell.as_path(),
            std::collections::VecDeque::from([shell.join("sh.exe")]),
        ),
    ] {
        let target_bin = root.join(subdir);
        std::fs::create_dir_all(&target_bin).unwrap();
        let mut checked = std::collections::BTreeSet::new();
        while let Some(image) = pending.pop_front() {
            let name = image.file_name().unwrap().to_str().unwrap().to_owned();
            if !checked.insert(name.to_ascii_lowercase()) {
                continue;
            }
            pending.extend(imported_images(&image, upstream));
            let target = target_bin.join(&name);
            std::fs::copy(&image, &target).unwrap();
            images.push(serde_json::json!({
                "path": Path::new(subdir).join(&name),
                "sha256": wefton_foundation::sha256_hex(&std::fs::read(&target).unwrap()),
            }));
        }
    }
    let upload_rel = Path::new("bin/git-upload-pack.exe");
    let upload_target = root.join(upload_rel);
    std::fs::copy(&upload, &upload_target).unwrap();
    images.push(serde_json::json!({
        "path": upload_rel,
        "sha256": wefton_foundation::sha256_hex(&std::fs::read(&upload_target).unwrap()),
    }));
    assert!((1..=32).contains(&images.len()), "{}", images.len());
    std::fs::write(
        root.join("git-closure.json"),
        serde_json::to_vec(&serde_json::json!({"images": images, "search": ["bin", "usr/bin"]}))
            .unwrap(),
    )
    .unwrap();
}

// Writer job and collector stand-ins ------------------------------------------

#[derive(Clone)]
struct Writer {
    agent: String,
    path: String,
    branch: String,
    base: String,
    integration: String,
    epoch: u64,
}

fn allocation_row(state: &dyn StatePorts, writer: &str) -> StoredRecord {
    state
        .project_store(PROJECT)
        .unwrap()
        .list("windows-writer-allocations", &|_| true)
        .unwrap()
        .into_iter()
        .find(|row| row.fields.get("path") == Some(&text(writer)))
        .expect("the writer allocation is recorded")
}

/// The closed writer run the writer job's close records (see the product's
/// `windows_writer::begin` and `verified_closed`).
fn record_closed_writer_run(state: &dyn StatePorts, writer: &Writer, task: &str, revision: u64) {
    let allocation = allocation_row(state, &writer.path);
    let field = |key: &str| allocation.fields.get(key).cloned().unwrap();
    let fields = [
        ("task", text(task)),
        (
            "revision",
            JsonValue::Number(JsonNumber::Unsigned(revision)),
        ),
        ("stage", text("closed")),
        ("run", text(&format!("run-{}-{revision}", writer.agent))),
        ("attempt", text(&format!("attempt-{revision}"))),
        (
            "epoch",
            JsonValue::Number(JsonNumber::Unsigned(writer.epoch)),
        ),
        ("root", field("rootIdentity")),
        ("registration", text(&format!("writer-{task}-{revision}"))),
        ("path", text(&writer.path)),
        ("base", text(&writer.base)),
        ("repository", field("repository")),
        ("integration", text(&writer.integration)),
        ("parent", field("parentIdentity")),
        ("tree", text(&format!("tree-{}-{revision}", writer.agent))),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect();
    let store = state.project_store(PROJECT).unwrap();
    match store.get("windows-writer-runs", &writer.agent).unwrap() {
        Some(old) => {
            store
                .update(
                    "windows-writer-runs",
                    &writer.agent,
                    Some(old.version),
                    &mut |row| {
                        row.fields.clone_from(&fields);
                        Ok(Some(row.clone()))
                    },
                )
                .unwrap();
        }
        None => {
            store
                .insert(
                    "windows-writer-runs",
                    &InsertRecord {
                        id: writer.agent.clone(),
                        fields,
                    },
                )
                .unwrap();
        }
    }
}

struct Lease(CandidateWitness);

impl CandidateLease for Lease {
    fn witness(&self) -> &CandidateWitness {
        &self.0
    }
    fn revalidate(&self, _: &dyn StatePorts) -> Result<(), WeftonError> {
        Ok(())
    }
    fn registered(self: Box<Self>) {}
}

/// Imports the writer's branch head, which must be the claimed tip, under the
/// candidate ref, never replacing an existing ref, as the product's collector
/// does.
struct Collector {
    integration: PathBuf,
    writers: Vec<Writer>,
}

impl NativeReportGit for Collector {
    fn collect(
        &self,
        _: &dyn StatePorts,
        worker: &StoredRecord,
        scope: &CandidateScope,
        claimed_tip: &str,
    ) -> Result<Box<dyn CandidateLease>, CandidateCollectionError> {
        let failure = CandidateCollectionError::Refused;
        let writer = self
            .writers
            .iter()
            .find(|writer| writer.agent == scope.agent_id)
            .ok_or_else(|| failure(refused("unknown_writer")))?;
        if worker.fields.get("worktree") != Some(&text(&writer.path)) {
            return Err(failure(refused("writer_moved")));
        }
        let reference = scope.candidate_ref().map_err(failure)?;
        host_git(
            &self.integration,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                &writer.path,
                &writer.branch,
            ],
        );
        if host_git(&self.integration, &["rev-parse", "FETCH_HEAD"]) != claimed_tip {
            return Err(failure(refused("report_tip_mismatch")));
        }
        host_git(
            &self.integration,
            &[
                "update-ref",
                &reference,
                claimed_tip,
                "0000000000000000000000000000000000000000",
            ],
        );
        Ok(Box::new(Lease(CandidateWitness {
            scope: scope.clone(),
            base: writer.base.clone(),
            tip: claimed_tip.to_owned(),
            repo_identity: writer.integration.clone(),
            reference,
            owner_epoch: writer.epoch.to_string(),
        })))
    }
    // Verification and cleanup belong to the installed owner that every
    // command after the report uses.
    fn verify_registered(
        &self,
        _: &dyn StatePorts,
        _: &CandidateWitness,
    ) -> Result<(), WeftonError> {
        Err(refused("verification_is_the_installed_owner"))
    }
    fn cleanup_closed(&self, _: &dyn StatePorts, _: &CandidateWitness) -> Result<(), WeftonError> {
        Err(refused("cleanup_is_the_installed_owner"))
    }
}

// Seed ------------------------------------------------------------------------

/// The Windows form of `seed_two_area_project`: the same project, agents and
/// two REPORTED tasks, where each report is a native report of a writer
/// allocation sealed as described above. `prepare` runs in the reporting
/// writer of TASK_PASS before it reports (on Linux it runs on the worktree
/// after the seed). Returns that writer's checkout.
pub(super) fn seed_two_area_project_with<T>(
    dir: &Path,
    prepare: impl FnOnce(&Path) -> T,
) -> (PathBuf, T) {
    let (writer, prepared, reports) = seed_two_area_project_reporting(dir, prepare, |_| {});
    for (task, report) in reports {
        let revision = report.unwrap_or_else(|error| panic!("native report of {task}: {error:?}"));
        assert_eq!(revision, 1);
    }
    (writer, prepared)
}

/// Seeds the two-area project with a pending restack on `TASK_PASS`, so its
/// worker's native report is the report of a restack. Returns what that report
/// answered and whether the task row is unchanged by it.
pub(super) fn report_pending_restack(dir: &Path) -> (WeftonError, bool) {
    let mut before = None;
    let (_, _, reports) = seed_two_area_project_reporting(
        dir,
        |_| (),
        |base| {
            let store = project_store(dir);
            let restack = JsonValue::Object(
                [
                    ("state".into(), text("pending")),
                    ("target".into(), text(base)),
                    ("oldBase".into(), text(base)),
                    ("reviewed".into(), text(base)),
                ]
                .into(),
            );
            store
                .update("tasks", TASK_PASS, None, &mut |t| {
                    t.fields.insert("restack".into(), restack.clone());
                    Ok(Some(t.clone()))
                })
                .unwrap();
            before = store.get("tasks", TASK_PASS).unwrap().map(|t| t.fields);
        },
    );
    let mut refused = None;
    for (task, report) in reports {
        if task == TASK_PASS {
            refused = Some(report.expect_err("a restack report must be refused on Windows"));
        } else {
            assert_eq!(report.unwrap(), 1, "{task}");
        }
    }
    let after = project_store(dir)
        .get("tasks", TASK_PASS)
        .unwrap()
        .map(|t| t.fields);
    (refused.unwrap(), before.is_some() && before == after)
}

type NativeReports = Vec<(&'static str, Result<u64, WeftonError>)>;

fn seed_two_area_project_reporting<T>(
    dir: &Path,
    prepare: impl FnOnce(&Path) -> T,
    before_report: impl FnOnce(&str),
) -> (PathBuf, T, NativeReports) {
    let data = dir.canonicalize().unwrap();
    let integration = data.join("integration");
    std::fs::create_dir(&integration).unwrap();
    std::fs::create_dir(integration.join("docs")).unwrap();
    std::fs::create_dir(integration.join("lib")).unwrap();
    std::fs::write(integration.join("docs/a.txt"), "area docs v1").unwrap();
    std::fs::write(integration.join("lib/b.txt"), "area lib v1").unwrap();
    std::fs::write(integration.join(SOURCE), "initial").unwrap();
    host_git(&integration, &["init", "--quiet", "-b", "main"]);
    host_git(&integration, &["add", "-A"]);
    host_git(&integration, &["commit", "--quiet", "-m", "initial"]);
    install_git_closure(&data);
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("name", text("two areas")),
            ("repo", text(&path(&integration))),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
            // As on Linux: one part's reviewer shares the author's vendor.
            (
                "policy",
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text("off"))].into()),
                    )]
                    .into(),
                ),
            ),
        ],
    );
    let catalog = ["gpt-5.6-terra", "claude-opus-4"].map(|model| {
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text("test.cli")),
                ("cliId".into(), text(model)),
                (
                    "efforts".into(),
                    JsonValue::Array([text("low"), text("high")].into()),
                ),
            ]
            .into(),
        )
    });
    put(
        &bind(dir),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(catalog.into()))],
    );

    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.clone(),
        data_source: "test".into(),
        actor: Some("human:operator".into()),
        project: Some(PROJECT.into()),
        json_output: false,
        platform: "win32".into(),
    };
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|failure| panic!("compose: {:?}", failure.cause));
    let state = set.state_inputs().unwrap().state.clone();
    let services = set.handles();
    let integration_identity = {
        let pin = state
            .filesystem()
            .checked_path(&integration.join(".git"), false)
            .unwrap();
        wefton_projects::worktree_alloc::win_allocation::directory_key(&pin.identity().unwrap())
            .unwrap()
    };
    std::fs::create_dir(data.join("writers")).unwrap();
    let base = host_git(&integration, &["rev-parse", "HEAD"]);
    let writers: Vec<Writer> = [(AUTHOR, "author-pass"), (AUTHOR_FAIL, "author-fail")]
        .into_iter()
        .enumerate()
        .map(|(index, (agent, leaf))| {
            let record = services
                .allocate_writer_worktree(
                    PROJECT,
                    &path(&data.join("writers").join(leaf)),
                    Some(leaf),
                )
                .unwrap();
            let allocation = allocation_row(state.as_ref(), &record.path);
            let field = |key: &str| match allocation.fields.get(key) {
                Some(JsonValue::String(value)) => value.clone(),
                other => panic!("allocation {key}: {other:?}"),
            };
            assert_eq!(field("base"), base, "the writer starts at main");
            assert_eq!(field("integrationIdentity"), integration_identity);
            Writer {
                agent: agent.into(),
                path: record.path.clone(),
                branch: field("branch"),
                base: field("base"),
                integration: field("integrationIdentity"),
                epoch: index as u64 + 1,
            }
        })
        .collect();

    let store = project_store(dir);
    let writer_of = |agent: &str| {
        writers
            .iter()
            .find(|w| w.agent == agent)
            .map(|w| w.path.clone())
    };
    for (id, role, model, vendor) in [
        (AUTHOR, "worker", "gpt-5.6-terra", "openai"),
        (AUTHOR_FAIL, "worker", "gpt-5.6-terra", "openai"),
        (REVIEWER_A, "reviewer", "gpt-5.6-terra", "openai"),
        (REVIEWER_B, "reviewer", "claude-opus-4", "anthropic"),
        (LEADER, "leader", "gpt-5.6-terra", "openai"),
    ] {
        let worktree = writer_of(id).unwrap_or_else(|| path(&integration));
        put(
            &store,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("name", text(role)),
                ("status", text("IDLE")),
                ("runtimePluginId", text("test.cli")),
                ("modelId", text(model)),
                ("vendor", text(vendor)),
                ("effort", text("high")),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                (
                    "modelSelection",
                    JsonValue::Object(
                        [
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
                ("worktree", text(&worktree)),
            ],
        );
    }
    for (task, author) in [(TASK_PASS, AUTHOR), (TASK_FAIL, AUTHOR_FAIL)] {
        put(
            &store,
            "tasks",
            task,
            [
                ("projectId", text(PROJECT)),
                ("assignee", text(author)),
                ("creator", text("human:operator")),
                ("state", text("ASSIGNED")),
                ("description", text("two area change")),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(0))),
            ],
        );
    }

    // A completed report names commits made since the writer's base. When the
    // test's own preparation made none, the writer changes one file in each of
    // the two review areas.
    let pass_writer = PathBuf::from(&writers[0].path);
    let prepared = prepare(&pass_writer);
    for writer in &writers {
        let checkout = Path::new(&writer.path);
        if host_git(checkout, &["rev-parse", "HEAD"]) == writer.base {
            std::fs::write(checkout.join("docs/a.txt"), "area docs v2").unwrap();
            std::fs::write(checkout.join("lib/b.txt"), "area lib v2").unwrap();
            host_git(checkout, &["add", "-A"]);
            host_git(checkout, &["commit", "--quiet", "-m", "two area change"]);
        }
    }
    let scoped = wefton::close_sequence::project_state(state.clone(), PROJECT.into());
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        scoped.clone(),
        clock.clone(),
    ));
    let tasks =
        wefton_messages::task_lifecycle::task_lifecycle(scoped, agents, services.clone(), clock)
            .with_report_root(state.clone())
            .with_native_report_git(Arc::new(Collector {
                integration: integration.clone(),
                writers: writers.clone(),
            }));
    before_report(&base);
    let mut reports = NativeReports::new();
    for (task, writer) in [(TASK_PASS, &writers[0]), (TASK_FAIL, &writers[1])] {
        record_closed_writer_run(state.as_ref(), writer, task, 1);
        let tip = host_git(Path::new(&writer.path), &["rev-parse", "HEAD"]);
        let reported = wefton_messages::task_lifecycle::report_task(
            &tasks,
            task,
            &wefton_messages::task_lifecycle::TaskReportRequest {
                written_label: None,
                actor: format!("agent:{}", writer.agent),
                artifacts: vec![],
                checks: vec![],
                summary: Some(format!("DONE tip={tip}")),
            },
        )
        .map(|reported| reported.report_revision);
        reports.push((task, reported));
    }
    drop(tasks);
    drop(set);
    (pass_writer, prepared, reports)
}

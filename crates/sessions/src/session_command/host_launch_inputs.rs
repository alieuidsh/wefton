use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use wefton_contracts::acp_manifest_facts::{self, TARGET_OS};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, FilesystemPort};

pub(super) struct LaunchPins {
    pub(super) cwd: PathBuf,
    pub(super) instructions_digest: String,
    pub(super) cancellation_ref: String,
}

fn unavailable(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "runtime launch input unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(super) fn workdir(
    agent: &JsonValue,
    repo: Option<&str>,
    write: bool,
    dispatch_pack: Option<&std::path::Path>,
) -> Result<PathBuf, WeftonError> {
    if is_dispatcher(agent) {
        return dispatch_pack
            .map(std::path::Path::to_path_buf)
            .ok_or_else(|| unavailable("dispatch_pack_unavailable"));
    }
    let fields = match agent {
        JsonValue::Object(fields) => Some(fields),
        _ => None,
    };
    let role = fields.and_then(|fields| match fields.get("role") {
        Some(JsonValue::String(role)) => Some(role.as_str()),
        _ => None,
    });
    let worktree = fields.and_then(|fields| match fields.get("worktree") {
        Some(JsonValue::String(path)) if !path.is_empty() => Some(path),
        _ => None,
    });
    if matches!(role, Some(role) if role.eq_ignore_ascii_case("integrator"))
        || (!write
            && (matches!(role, Some(role) if role.eq_ignore_ascii_case("researcher") || role.eq_ignore_ascii_case("dispatcher"))
                || worktree.is_none()))
    {
        return repo
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| unavailable("project_repo_unavailable"));
    }
    match worktree {
        Some(path) => Ok(PathBuf::from(path)),
        None => Err(missing_worktree()),
    }
}

pub(super) fn project_repo(
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    project: &str,
    agent: &JsonValue,
    write: bool,
) -> Result<Option<String>, WeftonError> {
    // The integrator never writes, so it sees the project read-only even
    // when the run asked for write access.
    let integrator = matches!(agent, JsonValue::Object(fields)
        if matches!(fields.get("role"), Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("integrator")));
    if (write && !integrator) || is_dispatcher(agent) {
        return Ok(None);
    }
    Ok(projects
        .projects()?
        .into_iter()
        .find(|row| row.id == project)
        .and_then(|row| row.repo))
}

pub(super) fn is_dispatcher(agent: &JsonValue) -> bool {
    matches!(agent, JsonValue::Object(fields)
        if matches!(fields.get("role"), Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("dispatcher")))
}

pub(super) struct DispatchPack {
    pub(super) dir: PathBuf,
    relative: PathBuf,
    root: Box<dyn FilesystemBoundary>,
}

fn pack_io_error() -> WeftonError {
    let mut error = unavailable("dispatch_pack_unavailable");
    error.code = ErrorCode::IoError;
    error
}

/// The dispatcher's pack folder, created when missing: the only folder its launch can read.
/// The project id and the agent id must each be one normal path component (the same check the
/// launch policy makes), so nothing is created or written outside `dispatch-packs`.
pub(super) fn prepare_dispatch_pack(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    project_id: &str,
    agent_id: &str,
) -> Result<DispatchPack, WeftonError> {
    let dir =
        wefton_foundation::core_path_key::checked_dispatch_pack_dir(data_dir, project_id, agent_id)
            .ok_or_else(|| {
                let mut error = unavailable("dispatch_pack_id_unconfirmed");
                error.code = ErrorCode::InvalidInput;
                error
            })?;
    let root = super::research_report::boundary(fs, data_dir).map_err(|_| pack_io_error())?;
    let mut relative = PathBuf::new();
    for part in [
        wefton_foundation::core_path_key::DISPATCH_PACKS_DIR_NAME,
        project_id,
        agent_id,
    ] {
        relative.push(part);
        let stat = || root.stat(&relative).map_err(|_| pack_io_error());
        let entry = match stat()? {
            Some(entry) => entry,
            None => match root.create_directory(&relative) {
                Ok(dir) => dir.identity(),
                Err(error) if error.code == ErrorCode::Conflict => {
                    stat()?.ok_or_else(pack_io_error)?
                }
                Err(_) => return Err(pack_io_error()),
            },
        };
        if entry.kind != EntryKind::Directory {
            return Err(pack_io_error());
        }
    }
    Ok(DispatchPack {
        dir,
        relative,
        root,
    })
}

/// Writes the pack and the brief of the dispatcher's turn into its pack folder, with its full role
/// details (L2): the folder is all the dispatcher can see, so its rules must be there too.
/// Every turn rewrites all three, so a person and the leader can always read what the
/// dispatcher of the current turn was given, whatever the turn input carried inline.
pub(super) fn write_dispatch_turn(
    folder: &DispatchPack,
    pack: &str,
    brief: &str,
    rules: &str,
) -> Result<(), WeftonError> {
    use wefton_session_rules::role_prompts::DISPATCH_RULES_FILE;
    for (name, text) in [
        ("pack.md", pack),
        ("brief.md", brief),
        (DISPATCH_RULES_FILE, rules),
    ] {
        let path = folder.relative.join(name);
        // Inherit the pack folder's access entries on Windows, including
        // the dispatcher's read access on later turns.
        let mode = if cfg!(windows) { 0o644 } else { 0o600 };
        match folder.root.stat(&path).map_err(|_| pack_io_error())? {
            Some(id) => folder
                .root
                .acquire_owned(&path, &id, "dispatch-pack")
                .and_then(|mut file| file.write(text.as_bytes(), mode))
                .map_err(|_| pack_io_error())?,
            None => {
                folder
                    .root
                    .create_file(&path, text.as_bytes(), mode)
                    .map_err(|_| pack_io_error())?;
            }
        }
    }
    Ok(())
}

fn missing_worktree() -> WeftonError {
    let mut error = unavailable("agent_worktree_unavailable");
    error
        .details
        .insert("field".into(), JsonValue::String("worktree".into()));
    error
}

pub(super) fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn mode(runtime: &str) -> Result<String, WeftonError> {
    #[cfg(feature = "test-runtime")]
    if runtime == "test.stub" {
        return Ok("app-server".into());
    }
    acp_manifest_facts::runtime_mode(TARGET_OS, runtime).map_err(unavailable)
}

#[cfg(test)]
fn mode_from_records(source: &str, runtime: &str) -> Result<String, WeftonError> {
    acp_manifest_facts::mode_from_records(source, TARGET_OS, runtime).map_err(unavailable)
}

fn cancellation_ref(run_id: &str) -> Result<String, WeftonError> {
    if run_id.is_empty() {
        return Err(unavailable("run_id_unavailable"));
    }
    Ok(format!("session.run/{run_id}"))
}

pub(super) fn produce(
    agent: &JsonValue,
    review_workspace: Option<PathBuf>,
    repo: Option<&str>,
    dispatch_pack: Option<&std::path::Path>,
    instructions: &str,
    run_id: &str,
    write: bool,
) -> Result<LaunchPins, WeftonError> {
    let cwd = match review_workspace {
        Some(path) => path,
        None => workdir(agent, repo, write, dispatch_pack)?,
    };
    let cancellation_ref = cancellation_ref(run_id)?;
    Ok(LaunchPins {
        cwd,
        instructions_digest: digest(instructions),
        cancellation_ref,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "test-runtime")]
    #[test]
    fn test_stub_mode_rides_app_server() {
        assert_eq!(mode("test.stub").unwrap(), "app-server");
        assert_eq!(
            mode("openai.codex").unwrap(),
            mode_from_records(
                include_str!("../../../../assets/runtimes/runtime_records.json"),
                "openai.codex"
            )
            .unwrap()
        );
    }

    #[test]
    fn reviewer_and_worker_launch_pins_select_their_own_workspace() {
        let worker = JsonValue::Object(
            [("worktree".into(), JsonValue::String("/data/worker".into()))].into(),
        );
        let copy = PathBuf::from("/data/review-copies/assigned/work/files");
        let reviewer = produce(
            &JsonValue::Null,
            Some(copy.clone()),
            None,
            None,
            "check the file",
            "review",
            false,
        )
        .unwrap();
        let repair = produce(&worker, None, None, None, "repair the file", "repair", true).unwrap();
        assert_eq!(reviewer.cwd, copy);
        assert_eq!(repair.cwd, PathBuf::from("/data/worker"));
        let missing = produce(&JsonValue::Null, None, None, None, "", "worker", true)
            .err()
            .unwrap();
        assert_eq!(
            missing.details["field"],
            JsonValue::String("worktree".into())
        );
    }

    #[test]
    fn worktree_and_digest_use_the_supplied_values() {
        let agent =
            JsonValue::Object([("worktree".into(), JsonValue::String("/work/a".into()))].into());
        assert_eq!(
            workdir(&agent, None, true, None).unwrap(),
            PathBuf::from("/work/a")
        );
        assert_eq!(
            workdir(&JsonValue::Null, None, true, None)
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            digest(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_ne!(digest("a"), digest("b"));
        assert_eq!(mode("openai.codex").unwrap(), "app-server");
        assert_eq!(mode("unknown").unwrap_err().code, ErrorCode::Unsupported);
        for source in [
            r#"{"profiles":[{"runtime_id":"r"}]}"#,
            r#"{"profiles":[{"runtime_id":"r","mode":""}]}"#,
            r#"{"profiles":[{"runtime_id":"r","mode":"a"},{"runtime_id":"r","mode":"b"}]}"#,
        ] {
            let error = mode_from_records(source, "r").unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_mode_missing".into()))
            );
        }
        assert_eq!(cancellation_ref("run1").unwrap(), "session.run/run1");
        assert_eq!(
            cancellation_ref("").unwrap_err().code,
            ErrorCode::Unsupported
        );
    }
}

#[cfg(test)]
#[test]
fn researcher_uses_repo_and_dispatcher_only_its_pack() {
    let researcher =
        JsonValue::Object([("role".into(), JsonValue::String("researcher".into()))].into());
    assert_eq!(
        workdir(&researcher, Some("/repo"), false, None).unwrap(),
        PathBuf::from("/repo")
    );
    assert!(workdir(&researcher, None, false, None).is_err());
    let dispatcher =
        JsonValue::Object([("role".into(), JsonValue::String("dispatcher".into()))].into());
    let pack = std::path::Path::new("/data/dispatch-packs/p/a");
    assert_eq!(
        workdir(&dispatcher, Some("/repo"), false, Some(pack)).unwrap(),
        pack.to_path_buf()
    );
    let error = workdir(&dispatcher, Some("/repo"), false, None).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("dispatch_pack_unavailable".into()))
    );
}

#[cfg(test)]
#[test]
fn dispatch_pack_holds_the_turn_pack_brief_and_role_details() {
    let temp = wefton_testkit::TempDir::new("dispatch-pack-test");
    let data = temp.canonicalize().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let folder = prepare_dispatch_pack(&fs, &data, "proj_1", "agent_1").unwrap();
    assert_eq!(
        folder.dir,
        data.join("dispatch-packs").join("proj_1").join("agent_1")
    );
    let read = |name: &str| {
        String::from_utf8(folder.root.read(&folder.relative.join(name)).unwrap()).unwrap()
    };
    let rules = wefton_session_rules::role_prompts::l2_details("dispatcher").unwrap();
    write_dispatch_turn(&folder, "PACK", "BRIEF", &rules).unwrap();
    assert_eq!(read("pack.md"), "PACK");
    assert_eq!(read("brief.md"), "BRIEF");
    assert_eq!(
        read(wefton_session_rules::role_prompts::DISPATCH_RULES_FILE),
        rules
    );
    write_dispatch_turn(&folder, "NEXT", "NEW", &rules).unwrap();
    assert_eq!(read("pack.md"), "NEXT");
    assert_eq!(read("brief.md"), "NEW");
}

#[cfg(test)]
#[test]
fn dispatch_pack_refuses_ids_that_are_not_one_path_component() {
    let temp = wefton_testkit::TempDir::new("dispatch-pack-ids");
    let root = temp.canonicalize().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let parent = super::research_report::boundary(&fs, &root).unwrap();
    let data = root.join("data");
    parent.create_directory(Path::new("data")).unwrap();
    for (project, agent) in [
        ("..", "agent_1"),
        ("proj_1", ".."),
        ("proj_1", "."),
        ("", "agent_1"),
        ("proj_1/../..", "agent_1"),
        ("proj_1", "x/y"),
        ("proj_1", r"x\y"),
    ] {
        if cfg!(not(windows)) && agent.contains('\\') {
            // A backslash is an ordinary file-name character on Linux, not a separator.
            continue;
        }
        let error = prepare_dispatch_pack(&fs, &data, project, agent)
            .err()
            .expect("invalid pack id");
        assert_eq!(error.code, ErrorCode::InvalidInput, "{project:?} {agent:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("dispatch_pack_id_unconfirmed".into())),
            "{project:?} {agent:?}"
        );
    }
    // Nothing was created: not the packs folder, and nothing next to the data folder.
    assert!(!data.join("dispatch-packs").exists());
    assert_eq!(
        parent.list(Path::new("")).unwrap(),
        vec![PathBuf::from("data")]
    );
}

#[cfg(test)]
#[test]
fn read_only_launches_use_repo_without_worktree() {
    for role in ["leader", "researcher", "worker"] {
        let agent = JsonValue::Object([("role".into(), JsonValue::String(role.into()))].into());
        assert_eq!(
            workdir(&agent, Some("/repo"), false, None).unwrap(),
            PathBuf::from("/repo"),
            "{role} read-only launch"
        );
        assert!(workdir(&agent, None, false, None).is_err());
        assert!(workdir(&agent, Some("/repo"), true, None).is_err());
    }
    for role in ["researcher", "dispatcher"] {
        let agent = JsonValue::Object(
            [
                ("role".into(), JsonValue::String(role.into())),
                ("worktree".into(), JsonValue::String("/work/a".into())),
            ]
            .into(),
        );
        let pack = Path::new("/data/dispatch-packs/p/a");
        let expected = if role == "dispatcher" {
            pack
        } else {
            Path::new("/repo")
        };
        assert_eq!(
            workdir(&agent, Some("/repo"), false, Some(pack)).unwrap(),
            expected,
            "{role} read-only launch stays in its scoped view"
        );
    }
    for role in ["leader", "worker"] {
        let agent = JsonValue::Object(
            [
                ("role".into(), JsonValue::String(role.into())),
                ("worktree".into(), JsonValue::String("/work/a".into())),
            ]
            .into(),
        );
        assert_eq!(
            workdir(&agent, Some("/repo"), false, None).unwrap(),
            PathBuf::from("/work/a"),
            "{role} read-only launch keeps its own tree"
        );
    }
}

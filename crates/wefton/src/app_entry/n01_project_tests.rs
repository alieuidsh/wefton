use super::*;
use std::sync::Arc;
use wefton_process::worktree_git::{GitRunAdapter, run_git_output};

#[cfg(unix)]
#[test]
fn non_utf8_rechecked_common_directory_cannot_widen_roots() {
    use std::os::unix::ffi::OsStringExt;
    let source = WorkerSourceIdentity {
        toplevel: PathBuf::from("/repo"),
        common_dir: PathBuf::from(std::ffi::OsString::from_vec(b"/git-\xff".to_vec())),
        head: "head".into(),
        branch: "branch".into(),
    };
    let widened = std::cell::Cell::new(false);
    let result = with_validated_source(&source, || {
        widened.set(true);
        Ok(())
    });
    assert!(result.is_err());
    assert!(
        !widened.get(),
        "invalid source must be refused before widening roots"
    );
}

#[test]
fn initialized_sandbox_preserves_the_recorded_network_and_refuses_a_mismatched_binary() {
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir(data.path().join("sandbox")).unwrap();
    std::fs::write(
        data.path().join("sandbox.json"),
        br#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"localhost/test:1","network":"none"}"#,
    )
    .unwrap();
    let authority = data.path().join("sandbox/authority.json");
    std::fs::write(
        &authority,
        br#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap();
    use wefton_foundation::core_error::JsonValue;
    let JsonValue::Object(policy) = initialized_sandbox(&filesystem).unwrap() else {
        panic!("project policy must be an object");
    };
    let sandbox = wefton_isolation_rules::iso_policy::normalize_sandbox(&policy["sandbox"])
        .unwrap()
        .unwrap();
    assert_eq!(
        sandbox.network,
        wefton_contracts::platform_policy_records::NetworkMode::None
    );
    std::fs::write(
        &authority,
        br#"{"backend":"bwrap","binary":"/usr/bin/other"}"#,
    )
    .unwrap();
    assert_eq!(
        initialized_sandbox(&filesystem).unwrap_err().code,
        ErrorCode::Forbidden
    );
}

#[cfg(target_os = "linux")]
#[test]
fn initialized_sandbox_refuses_allowlist_on_linux() {
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir(data.path().join("sandbox")).unwrap();
    std::fs::write(
        data.path().join("sandbox.json"),
        br#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"localhost/test:1","network":"allowlist"}"#,
    )
    .unwrap();
    std::fs::write(
        data.path().join("sandbox/authority.json"),
        br#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap();
    let err = initialized_sandbox(&filesystem).unwrap_err();
    std::fs::write(
        data.path().join("sandbox.json"),
        br#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"localhost/test:1","network":"full","egress":{"allow":["example.invalid"]}}"#,
    ).unwrap();
    assert!(
        initialized_sandbox(&filesystem)
            .unwrap_err()
            .message
            .contains("sandbox.egress")
    );
    assert_eq!(
        err.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "network_allowlist_unsupported".into()
        )),
        "{err:?}"
    );
}

#[test]
fn windows_sandbox_parser_rejects_hostile_documents() {
    let valid =
        r#"{"kind":"container","runtime":"windows-mxc","backend":"windows-mxc","network":"full"}"#;
    assert_eq!(parse_windows_sandbox(valid.as_bytes()).unwrap().len(), 4);
    let open = valid.trim_end_matches('}');
    for hostile in [
        format!("{open},\"network\":\"full\"}}").into_bytes(),
        format!("{open},\"network\":\"none\"}}").into_bytes(),
        format!("{open},\"extra\":\"x\"}}").into_bytes(),
        format!("{valid} garbage").into_bytes(),
        valid.replace("\"full\"", "\"none\"").into_bytes(),
        valid.replace("\"full\"", "true").into_bytes(),
        format!("{valid}{}garbage", " ".repeat(64 * 1024)).into_bytes(),
    ] {
        assert!(parse_windows_sandbox(&hostile).is_err());
    }
}

#[test]
// gitrepo-reviewed: owned_worktree_is_at_recorded_commit_and_rejects_mismatch
fn owned_worktree_is_at_recorded_commit_and_rejects_mismatch() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let output =
            run_git_output(&repo, &args, &std::env::vars().collect(), None, &fresh).unwrap();
        assert_eq!(
            output.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "initial",
    ]);
    let head = git(&["rev-parse", "HEAD"]);
    let alloc = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap()),
        std::env::vars().collect(),
        "linux",
        Arc::new(GitRunAdapter),
    );
    let request = WriterWorktreeRequest {
        repo: Some(repo.to_str().unwrap().into()),
        worktree: root.path().join("worker").to_str().unwrap().into(),
        name: Some("worker".into()),
        project_id: "project".into(),
        verified_git_folder: None,
    };
    assert!(
        wefton_projects::worktree_alloc::ensure_verified_writer_worktree(
            &alloc,
            &request,
            &"0".repeat(40)
        )
        .is_err()
    );
    assert!(!Path::new(&request.worktree).exists());
    let made =
        wefton_projects::worktree_alloc::ensure_verified_writer_worktree(&alloc, &request, &head)
            .unwrap();
    assert!(made.created);
    // The seat's worktree verifies against the project's known git folder.
    let seat = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
        Path::new(&made.path),
        request.verified_git_folder.clone(),
        &repo,
    );
    let result = run_git_output(
        Path::new(&made.path),
        &["rev-parse".into(), "HEAD".into()],
        &std::env::vars().collect(),
        None,
        &seat,
    )
    .unwrap();
    assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), head);
    wefton_projects::worktree_alloc::undo_writer_worktree(&alloc, repo.to_str().unwrap(), &made)
        .unwrap();
}

#[test]
fn evidence_writer_preserves_observed_values() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let value = serde_json::json!({"id": "real-project", "path": "/actual/path"});
    with_ports(&dir, |ports| {
        let sink = EvidenceSink {
            dir: &dir,
            io: &write_and_sync,
        };
        write_evidence(ports.filesystem, &sink, "project", value.clone()).unwrap();
        assert_eq!(read_json(&dir.join("project")).unwrap(), value);
        let missing = dir.join("missing");
        let sink = EvidenceSink {
            dir: &missing,
            io: &write_and_sync,
        };
        assert!(write_evidence(ports.filesystem, &sink, "worker-worktree", value).is_err());
    });
}

#[test]
fn missing_and_malformed_evidence_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    assert!(read_json(&root.path().join("missing")).is_err());
    std::fs::write(root.path().join("invalid"), b"not json").unwrap();
    assert!(read_json(&root.path().join("invalid")).is_err());
    assert!(field(&serde_json::json!({"head": ""}), "head").is_err());
}

use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};

type R<T> = Result<T, WeftonError>;
struct Allow;
impl EffectAuthorization for Allow {
    fn authorize_effect(&self, who: &str, op: &str, scope: &EffectScope) -> R<EffectEvidence> {
        Ok(EffectEvidence {
            decision_id: "test".into(),
            principal: who.into(),
            operation: op.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }
    fn with_effect(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &str,
        _: &EffectScope,
        effect: &mut dyn FnMut() -> R<()>,
    ) -> R<()> {
        effect()
    }
    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        _: &mut dyn FnMut() -> R<ProcessTreeIdentity>,
    ) -> R<ProcessTreeIdentity> {
        Err(failure("unused"))
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let out = run_git_output(dir, &args, &std::env::vars().collect(), None, &fresh).unwrap();
    assert_eq!(out.exit_code, 0, "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().expect("resolve existing Git test path")
}

fn commit(repo: &Path, flags: &str) {
    let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
    git(repo, &[&identity[..], &["commit", flags, "next"]].concat());
}

fn record_git_metadata(sandbox: &Path, repo: &Path, common: &Path, head: &str, branch: &str) {
    let top = repo.canonicalize().unwrap();
    let common = common.canonicalize().unwrap();
    let top = top.to_str().unwrap();
    let common = common.to_str().unwrap();
    let identity = git_identity(top, common, head, branch);
    let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
        "toplevel": top, "common_dir": common, "identity_sha256": identity});
    std::fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
}

fn step_two(root: &Path) -> (OpenProjectRequest, PathBuf, PathBuf, PathBuf) {
    let root = root.canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("file.txt"), "content").unwrap();
    git(&repo, &["add", "file.txt"]);
    commit(&repo, "-qm");
    let common = git(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let (head, branch) = (
        git(&repo, &["rev-parse", "HEAD"]),
        git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
    );
    let top = repo.to_str().unwrap();
    let sandbox = root.join("data/sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    record_git_metadata(&sandbox, &repo, Path::new(&common), &head, &branch);
    let roots = serde_json::json!({"write": [root.to_str().unwrap()]});
    std::fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
    std::fs::create_dir(root.join("evidence")).unwrap();
    let request = OpenProjectRequest {
        checks_source: None,
        name: "project".into(),
        repo: Some(top.into()),
        policy: None,
        actor: "human:test".into(),
        now: std::time::SystemTime::now(),
        main_ref: None,
        verified_git_folder: None,
    };
    (
        request,
        root.join("worker"),
        root.join("data"),
        root.join("evidence"),
    )
}

#[test]
fn win_srcid_fixture_recording_validates_canonical_source() {
    let root = tempfile::Builder::new()
        .prefix("source identity 中文 ")
        .tempdir()
        .unwrap();
    println!("temporary root: {}", root.path().display());
    let (_, _, data, _) = step_two(root.path());
    let repo = root.path().canonicalize().unwrap().join("repo");
    let common = PathBuf::from(git(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ));
    let alias = common.join("..").join(common.file_name().unwrap());
    let canonical = common.canonicalize().unwrap();
    assert_eq!(alias.canonicalize().unwrap(), canonical);
    assert_ne!(alias, canonical);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let env = std::env::vars().collect();
    let mut recorded = None;
    for spelling in [&common, &alias] {
        record_git_metadata(&data.join("sandbox"), &repo, spelling, &head, &branch);
        let meta = read_json(&data.join("sandbox/git-metadata.json")).unwrap();
        let identity = WorkerSourceIdentity {
            toplevel: PathBuf::from(meta["toplevel"].as_str().unwrap()),
            common_dir: PathBuf::from(meta["common_dir"].as_str().unwrap()),
            head: meta["head"].as_str().unwrap().into(),
            branch: meta["branch"].as_str().unwrap().into(),
        };
        assert_eq!(
            meta["identity_sha256"].as_str().unwrap(),
            git_identity(
                identity.toplevel.to_str().unwrap(),
                identity.common_dir.to_str().unwrap(),
                &identity.head,
                &identity.branch
            )
        );
        for source in [
            &repo,
            &repo.parent().unwrap().join("repo"),
            &repo.join("..").join("repo"),
        ] {
            let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
            let validation = validate_worker_source(source, &identity, &env, &fresh);
            assert!(
                validation.is_ok(),
                "fixture-recorded identity must validate: {validation:?}"
            );
        }
        recorded = Some(identity);
    }
    let identity = recorded.unwrap();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let mut wrong_common = identity.clone();
    wrong_common.common_dir = repo.clone();
    assert_eq!(
        validate_worker_source(&repo, &wrong_common, &env, &fresh)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityFailure
    );
    let mut wrong_branch = identity.clone();
    wrong_branch.branch.push_str("-wrong");
    assert_eq!(
        validate_worker_source(&repo, &wrong_branch, &env, &fresh)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityFailure
    );
    std::fs::write(repo.join("file.txt"), "changed").unwrap();
    git(&repo, &["add", "file.txt"]);
    commit(&repo, "-qm");
    assert_eq!(
        validate_worker_source(&repo, &identity, &env, &fresh)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityFailure
    );
}

fn record(request: &OpenProjectRequest) -> ProjectRecord {
    ProjectRecord {
        id: "project_0000000000000000000000000000000a".into(),
        name: request.name.clone(),
        repo: request.repo.clone(),
        policy: wefton_foundation::core_error::JsonValue::Null,
        created_at: request.now,
    }
}

fn with_ports<T>(root: &Path, run: impl FnOnce(&CopyPorts<'_>) -> T) -> T {
    let filesystem =
        std::sync::Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        std::env::vars().collect(),
        "linux",
        Arc::new(GitRunAdapter),
    );
    run(&CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "agent",
    })
}

fn test_filesystem(
    data: &Path,
) -> std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort> {
    std::sync::Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap())
}

#[test]
fn worker_copy_has_its_own_git_dir_bound_to_the_step_two_identity() {
    let root = tempfile::tempdir().unwrap();
    let (request, worktree, data, evidence) = step_two(root.path());
    let env = std::env::vars().collect();
    let prepared = prepare(
        &request,
        &worktree,
        &data,
        &env,
        test_filesystem(&data).as_ref(),
    )
    .unwrap();
    let (_, copy) = with_ports(root.path(), |ports| {
        finish(
            record(&request),
            &prepared,
            &worktree,
            &evidence,
            &env,
            ports,
            "human:test",
        )
    })
    .unwrap();
    let source_git = prepared.repo.join(".git");
    let copy_git = git(Path::new(&copy.path), &["rev-parse", "--absolute-git-dir"]);
    assert_ne!(canonical(Path::new(&copy_git)), canonical(&source_git));
    assert!(canonical(Path::new(&copy_git)).starts_with(canonical(Path::new(&copy.path))));
    assert!(
        !Path::new(&copy_git)
            .join("objects/info/alternates")
            .exists()
    );
    assert_eq!(
        git(Path::new(&copy.path), &["rev-parse", "HEAD"]),
        prepared.source.head
    );
    let branch = copy.branch.clone().unwrap();
    assert_eq!(
        git(
            Path::new(&copy.path),
            &["rev-parse", "--abbrev-ref", "HEAD"]
        ),
        branch
    );
    assert_eq!(
        copy.authority.own_branch_ref,
        format!("refs/heads/{branch}")
    );
    let seen = read_json(&evidence.join("worker-worktree")).unwrap();
    assert_eq!(
        seen["git_dir"].as_str().expect("recorded git dir"),
        canonical(Path::new(&copy_git))
            .to_string_lossy()
            .into_owned(),
    );
    assert_ne!(
        seen["git_dir"],
        prepared.source.common_dir.to_str().unwrap()
    );
    assert_eq!(seen["identity_sha256"], prepared.identity);
    assert_eq!(seen["head"], prepared.source.head);
    assert!(read_json(&evidence.join("project")).is_ok());
    assert!(git(Path::new(&copy.path), &["remote"]).is_empty());
}

#[test]
fn mismatched_identity_is_refused_without_creating_anything() {
    let root = tempfile::tempdir().unwrap();
    let (request, worktree, data, evidence) = step_two(root.path());
    let env = std::env::vars().collect();
    let prepared = prepare(
        &request,
        &worktree,
        &data,
        &env,
        test_filesystem(&data).as_ref(),
    )
    .unwrap();
    let path = data.join("sandbox/git-metadata.json");
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, original.replace(&prepared.identity, &"0".repeat(64))).unwrap();
    // Identity is derived live from the repository itself (D02), so a
    // stale or moved stored record does not block opening the setup
    // repository, and a new HEAD yields the new live identity.
    assert!(
        prepare(
            &request,
            &worktree,
            &data,
            &env,
            test_filesystem(&data).as_ref()
        )
        .is_ok()
    );
    std::fs::write(&path, original).unwrap();
    std::fs::write(prepared.repo.join("file.txt"), "changed").unwrap();
    commit(&prepared.repo, "-aqm");
    let changed = prepare(
        &request,
        &worktree,
        &data,
        &env,
        test_filesystem(&data).as_ref(),
    )
    .unwrap();
    assert_ne!(changed.identity, prepared.identity);
    let refused = with_ports(root.path(), |ports| {
        finish(
            record(&request),
            &prepared,
            &worktree,
            &evidence,
            &env,
            ports,
            "human:test",
        )
    });
    assert!(refused.is_err());
    assert!(!worktree.exists());
    assert_eq!(std::fs::read_dir(&evidence).unwrap().count(), 0);
}

#[test]
fn destination_inside_the_repository_or_already_present_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let (request, worktree, data, evidence) = step_two(root.path());
    let env = std::env::vars().collect();
    let prepared = prepare(
        &request,
        &worktree,
        &data,
        &env,
        test_filesystem(&data).as_ref(),
    )
    .unwrap();
    let run = |target: &Path| {
        with_ports(root.path(), |ports| {
            finish(
                record(&request),
                &prepared,
                target,
                &evidence,
                &env,
                ports,
                "human:test",
            )
        })
    };
    assert!(run(&prepared.repo.join("inside")).is_err());
    assert!(!prepared.repo.join("inside").exists());
    std::fs::create_dir(&worktree).unwrap();
    assert!(run(&worktree).is_err());
    assert_eq!(std::fs::read_dir(&worktree).unwrap().count(), 0);
}

#[test]
fn evidence_failure_removes_the_copy_and_what_was_written() {
    let root = tempfile::tempdir().unwrap();
    let (request, worktree, data, evidence) = step_two(root.path());
    let env = std::env::vars().collect();
    let prepared = prepare(
        &request,
        &worktree,
        &data,
        &env,
        test_filesystem(&data).as_ref(),
    )
    .unwrap();
    std::fs::write(evidence.join("worker-worktree"), "taken").unwrap();
    let refused = with_ports(root.path(), |ports| {
        finish(
            record(&request),
            &prepared,
            &worktree,
            &evidence,
            &env,
            ports,
            "human:test",
        )
    });
    assert!(refused.is_err());
    assert!(!worktree.exists());
    assert!(!evidence.join("project").exists());
    assert_eq!(
        std::fs::read_to_string(evidence.join("worker-worktree")).unwrap(),
        "taken"
    );
}

fn failing_after_open(
    only: &'static str,
    sync_fails: bool,
) -> impl Fn(&Path, &mut std::fs::File, &[u8]) -> std::io::Result<()> {
    move |path: &Path, file: &mut std::fs::File, bytes: &[u8]| {
        use std::io::Write;
        if path.file_name().and_then(|n| n.to_str()) != Some(only) {
            return write_and_sync(path, file, bytes);
        }
        let cut = if sync_fails {
            bytes.len()
        } else {
            bytes.len() / 2
        };
        file.write_all(&bytes[..cut])?;
        Err(std::io::Error::other("injected failure"))
    }
}

#[test]
fn write_or_sync_failure_after_open_removes_that_file() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    for sync_fails in [false, true] {
        let io = failing_after_open("project", sync_fails);
        let sink = EvidenceSink { dir: &dir, io: &io };
        let value = serde_json::json!({"id": "real-project"});
        let error = with_ports(&dir, |ports| {
            write_evidence(ports.filesystem, &sink, "project", value).unwrap_err()
        });
        assert_eq!(error.message, "evidence write failed");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}

#[test]
fn failed_removal_is_reported_beside_the_write_error() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let io = |path: &Path, _: &mut std::fs::File, _: &[u8]| -> std::io::Result<()> {
        std::fs::remove_file(path).unwrap();
        Err(std::io::Error::other("injected failure"))
    };
    let sink = EvidenceSink { dir: &dir, io: &io };
    let error = with_ports(&dir, |ports| {
        write_evidence(ports.filesystem, &sink, "project", serde_json::json!({})).unwrap_err()
    });
    let text = error.message;
    assert!(text.contains("evidence write failed"), "{text}");
    assert!(text.contains("evidence cleanup failed"), "{text}");
}

#[test]
fn write_failure_on_the_second_evidence_file_rolls_everything_back() {
    let root = tempfile::tempdir().unwrap();
    let (request, worktree, data, evidence) = step_two(root.path());
    let env = std::env::vars().collect();
    let prepared = prepare(
        &request,
        &worktree,
        &data,
        &env,
        test_filesystem(&data).as_ref(),
    )
    .unwrap();
    let io = failing_after_open("worker-worktree", false);
    let sink = EvidenceSink {
        dir: &evidence,
        io: &io,
    };
    let refused = with_ports(root.path(), |ports| {
        finish_with(
            record(&request),
            &prepared,
            &worktree,
            &sink,
            &env,
            ports,
            "human:test",
        )
    });
    let text = refused.unwrap_err().message;
    assert!(text.contains("evidence write failed"), "{text}");
    assert!(!text.contains("cleanup failed"), "{text}");
    assert_eq!(std::fs::read_dir(&evidence).unwrap().count(), 0);
    assert!(!worktree.exists());
}

/// The folder step of one open (worktree, then evidence) and what it created.
macro_rules! created_for_open {
    ($filesystem:expr, $data:expr, $id:expr) => {{
        let mut created = Vec::new();
        created.extend(
            defaulted_directory($filesystem, $data, $id, "worktrees")
                .unwrap()
                .1,
        );
        created.extend(
            defaulted_directory($filesystem, $data, $id, "evidence")
                .unwrap()
                .1,
        );
        created
    }};
}

fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

/// One folder that cannot be removed must not leave the others behind, and a folder this open
/// did not create (replaced by someone else, or another project's) is never removed.
#[test]
fn failed_open_cleanup_tries_every_folder_and_spares_what_it_did_not_create() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let filesystem = test_filesystem(&data);
    let id = "project_0000000000000000000000000000000d";
    let created = created_for_open!(filesystem.as_ref(), &data, id);
    let ours = data.join("worktrees").join(id);
    std::fs::rename(&ours, data.join("set-aside")).unwrap();
    std::fs::create_dir(&ours).unwrap();
    std::fs::write(ours.join("theirs.txt"), "theirs").unwrap();
    std::fs::create_dir(data.join("worktrees").join("other-project")).unwrap();

    let error = remove_created_project_dirs(filesystem.as_ref(), &data, &created).unwrap_err();
    assert!(!error.message.is_empty());
    assert_eq!(
        std::fs::read_to_string(ours.join("theirs.txt")).unwrap(),
        "theirs"
    );
    assert!(data.join("worktrees").join("other-project").is_dir());
    assert!(data.join("set-aside").is_dir());
    assert!(
        !data.join("evidence").exists(),
        "left behind: {:?}",
        entries(&data)
    );
}

/// The cleanup runs right after the failing step. On Windows a Git child that step stopped can
/// still hold the new worker folder (its working directory) while it exits, longer on a busy
/// machine; the cleanup waits for it to let go and then leaves nothing this open created.
#[cfg(windows)]
#[test]
fn failed_open_cleanup_waits_for_a_created_folder_still_held_by_an_exiting_child() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let filesystem = test_filesystem(&data);
    let id = "project_0000000000000000000000000000000c";
    let created = created_for_open!(filesystem.as_ref(), &data, id);
    let worker = data.join("worktrees").join(id).join("worker");
    std::fs::create_dir_all(worker.join(".git").join("objects")).unwrap();
    let object = worker.join(".git").join("objects").join("1f");
    std::fs::write(&object, b"object").unwrap();
    let mut permissions = std::fs::metadata(&object).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&object, permissions).unwrap();
    // Held the way a working directory is: open, shared for reading and writing, not deletion.
    let hold = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&worker)
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1_500));
        drop(hold);
    });
    let start = std::time::Instant::now();
    let result = remove_created_project_dirs(filesystem.as_ref(), &data, &created);
    let waited = start.elapsed();
    release.join().unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert!(
        waited >= std::time::Duration::from_millis(1_000),
        "the hold did not block removal: {waited:?}"
    );
    assert!(
        entries(&data).is_empty(),
        "left behind: {:?}",
        entries(&data)
    );
}

#[test]
fn unavailable_repository_refusal_names_the_cause_in_one_bilingual_line() {
    let root = tempfile::tempdir().unwrap();
    let (mut request, worker, data, _) = step_two(root.path());
    let mut env: wefton_contracts::child_env::ChildEnvironment = std::env::vars().collect();
    env.insert("LANG".into(), "zh_TW.UTF-8".into());
    env.insert("LC_ALL".into(), "zh_TW.UTF-8".into());
    env.insert("LANGUAGE".into(), "zh_TW:zh".into());
    let repo = PathBuf::from(request.repo.clone().unwrap());
    let refusal = |request: &OpenProjectRequest| {
        let Err(error) = windows_prepare(request, &worker, &data, &env) else {
            panic!("an unusable repository must be refused");
        };
        assert!(
            error.message.starts_with("repository unavailable: "),
            "{}",
            error.message
        );
        assert!(
            error.message.contains(" / 儲存庫無法使用："),
            "{}",
            error.message
        );
        assert!(!error.message.contains('\n'), "{}", error.message);
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "project_repo_unavailable".into()
            ))
        );
        error.message
    };

    git(&repo, &["checkout", "-q", "--detach"]);
    let detached = refusal(&request);
    assert!(detached.contains("HEAD is not on a branch"), "{detached}");

    let plain = root.path().canonicalize().unwrap().join("plain");
    std::fs::create_dir(&plain).unwrap();
    request.repo = Some(plain.to_string_lossy().into_owned());
    let not_git = refusal(&request);
    assert!(not_git.contains("git rev-parse failed"), "{not_git}");
    assert!(not_git.contains("not a git repository"), "{not_git}");
}

#[test]
fn open_git_failure_preserves_bubblewrap_refusal() {
    let refusal = "cannot run git in /home/person/project: bubblewrap is missing or cannot start a sandbox on this machine, so this repository command is refused; install the bubblewrap package (`sudo apt update && sudo apt install bubblewrap`), or on Ubuntu 24.04+ where AppArmor denies user namespaces allow bwrap with a persistent AppArmor profile, then rerun `wefton setup` / 無法在 /home/person/project 執行 git：這台機器缺少 bubblewrap 或無法啟動沙盒，因此拒絕執行這個儲存庫指令；請安裝 bubblewrap 套件（`sudo apt update && sudo apt install bubblewrap`），或在 AppArmor 阻擋使用者命名空間的 Ubuntu 24.04 以上版本為 bwrap 設定永久 AppArmor 設定檔，然後重新執行 `wefton setup`";
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: refusal.into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("git rev-parse failed".into()),
        )]
        .into_iter()
        .collect(),
    };
    let shown = open_git_failure(error, "git repository lookup failed");
    assert_eq!(shown.message, refusal);
    for text in [
        "cannot run git in",
        "bubblewrap",
        "sudo apt update && sudo apt install bubblewrap",
        "AppArmor",
        "wefton setup",
    ] {
        assert!(shown.message.contains(text), "{text}: {}", shown.message);
    }
}

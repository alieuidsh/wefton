use super::*;
use std::sync::Mutex;
use wefton_execution_ports::transport::RuntimeWriteAccess;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};

type R<T> = Result<T, WeftonError>;

struct FakeStore(Mutex<Vec<StoredRecord>>);

impl StorePort for FakeStore {
    fn get(&self, _collection: &str, id: &str) -> R<Option<StoredRecord>> {
        Ok(self.0.lock().unwrap().iter().find(|r| r.id == id).cloned())
    }
    fn list(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> {
        unreachable!()
    }
    fn insert(&self, _: &str, _: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
        unreachable!()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<DurableCommit<StoredRecord>> {
        unreachable!()
    }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
        unreachable!()
    }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
        unreachable!()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
    ) -> R<DurableCommit<Vec<String>>> {
        unreachable!()
    }
    fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> R<DurableCommit<()>> {
        unreachable!()
    }
    fn acquire_file_lock(&self, _: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
        unreachable!()
    }
}

struct FakeState {
    store: FakeStore,
    filesystem: crate::fs_boundary::HostFilesystemAdapter,
}

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        unreachable!()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        unreachable!()
    }
    fn project_store(&self, _: &str) -> R<&dyn StorePort> {
        Ok(&self.store)
    }
}

fn agent_record(id: &str, project_id: &str, runtime: &str) -> StoredRecord {
    StoredRecord {
        id: id.into(),
        version: 1,
        fields: [
            ("projectId".into(), JsonValue::String(project_id.into())),
            ("runtimePluginId".into(), JsonValue::String(runtime.into())),
        ]
        .into_iter()
        .collect(),
    }
}

fn launch_scope(project_id: &str, agent_id: &str) -> LaunchScope {
    LaunchScope {
        project_id: project_id.into(),
        agent_id: agent_id.into(),
        session_id: "sess_1".into(),
        mode: RuntimeWriteAccess::Write,
    }
}

#[test]
fn fresh_stage_writes_l1_and_finish_removes_file() {
    let dir = tempfile::tempdir().unwrap();
    let l1 = "Precedence: test\n# Worker\n";
    let staged = stage_in_dir(dir.path(), "AGENTS.md", l1).unwrap();
    let target = dir.path().join("AGENTS.md");
    assert_eq!(staged.path(), target);
    assert_eq!(staged.staged_bytes(), l1.len());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), l1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);
    }
    staged.finish().unwrap();
    assert!(!target.exists());
}

#[test]
fn exact_262144_byte_existing_file_stages_and_restores_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("AGENTS.md");
    let original = vec![b'A'; MAX_EXISTING_BYTES];
    std::fs::write(&target, &original).unwrap();

    let l1 = "Precedence: test\n- [l1.scope | topic=scope | strength=safety] bounded.\n";
    let staged = stage_in_dir(dir.path(), "AGENTS.md", l1).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), l1);
    staged.finish().unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), original);
}

#[test]
fn existing_file_over_262144_bytes_is_refused_without_modification() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("AGENTS.md");
    let oversize = vec![b'B'; MAX_EXISTING_BYTES + 1];
    std::fs::write(&target, &oversize).unwrap();

    let err = stage_in_dir(dir.path(), "AGENTS.md", "small L1")
        .err()
        .expect("must refuse > 262144 byte file");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("l1_instruction_file_too_large".into()))
    );
    assert_eq!(
        std::fs::read(&target).unwrap().len(),
        MAX_EXISTING_BYTES + 1
    );
}

#[test]
fn symlink_and_directory_targets_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("AGENTS.md")).unwrap();
    let err = stage_in_dir(dir.path(), "AGENTS.md", "small L1")
        .err()
        .expect("directory target must be refused");
    assert_eq!(err.code, ErrorCode::Forbidden);
    std::fs::remove_dir(dir.path().join("AGENTS.md")).unwrap();

    #[cfg(unix)]
    {
        let victim = dir.path().join("victim.md");
        std::fs::write(&victim, "keep-me").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("AGENTS.md")).unwrap();
        let err = stage_in_dir(dir.path(), "AGENTS.md", "small L1")
            .err()
            .expect("symlink target must be refused");
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep-me");
    }
}

#[test]
fn oversize_l1_content_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let big = "x".repeat(MAX_L1_BYTES + 1);
    let err = stage_in_dir(dir.path(), "AGENTS.md", &big)
        .err()
        .expect("must refuse > 4096 byte L1");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(!dir.path().join("AGENTS.md").exists());
}

#[test]
fn portable_non_linux_staging_matches_linux_membership_and_private_dir_checks() {
    let root = tempfile::tempdir().unwrap();
    let other_root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let state = Arc::new(FakeState {
        store: FakeStore(Mutex::new(vec![agent_record(
            "agent_a",
            "project-a",
            "openai.codex",
        )])),
        filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let scope_a = launch_scope("project-a", "agent_a");
    let l1 = "Precedence: test\n- [l1.scope | topic=scope | strength=safety] bounded.\n";

    // 1. Mismatched bound data root is refused.
    let err = stage_for_agent_portable(
        state.as_ref(),
        other_root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .err()
    .expect("unbound data root must be refused");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("agent_root_mismatch".into()))
    );

    // 2. Unknown agent or foreign project membership is refused.
    let err = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &launch_scope("project-a", "agent_missing"),
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .err()
    .expect("missing agent must be refused");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("agent_not_found".into()))
    );

    let err = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &launch_scope("project-b", "agent_a"),
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .err()
    .expect("foreign project must be refused");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("agent_scope_mismatch".into()))
    );

    // 3. Pre-planted symlink intermediate component is refused without writing outside root.
    let base = root.path().join("agent-state");
    std::fs::create_dir(&base).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    crate::link_fixture::security_redirect(outside.path(), &base.join("agent_a")).unwrap();
    let err = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .err()
    .expect("symlinked intermediate component must be refused");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(
        std::fs::read_dir(outside.path()).unwrap().next().is_none(),
        "staging must never write through symlink outside data root"
    );
    let _ = std::fs::remove_file(base.join("agent_a"));
    let _ = std::fs::remove_dir(base.join("agent_a"));

    // 4. Pre-existing unowned agent directory (missing .project marker) is refused.
    std::fs::create_dir(base.join("agent_a")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(base.join("agent_a"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let err = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .err()
    .expect("unowned existing agent dir must be refused");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("agent_owner_unconfirmed".into()))
    );
    std::fs::remove_dir(base.join("agent_a")).unwrap();

    // 5. Valid member stages AGENTS.md with .project ownership marker and cleans up on finish().
    let staged = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(base.join("agent_a/.project")).unwrap(),
        "project-a"
    );
    assert_eq!(std::fs::read_to_string(staged.path()).unwrap(), l1);
    let staged_path = staged.path().to_path_buf();
    staged.finish().unwrap();
    assert!(!staged_path.exists());

    // 6. Existing directory owned by project-a refuses staging if agent record switches to project-b.
    state.store.0.lock().unwrap()[0] = agent_record("agent_a", "project-b", "openai.codex");
    let err = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &launch_scope("project-b", "agent_a"),
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .err()
    .expect("project marker mismatch must be refused");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("agent_owner_mismatch".into()))
    );

    // 7. On Linux, stage_for_agent also uses the exact same shared membership check.
    state.store.0.lock().unwrap()[0] = agent_record("agent_a", "project-a", "openai.codex");
    let linux_staged = stage_for_agent(
        state.clone(),
        root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(linux_staged.path()).unwrap(), l1);
    linux_staged.finish().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn portable_staging_refuses_intermediate_directory_swapped_for_symlink_after_preparation() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("codex")).unwrap();
    let state = Arc::new(FakeState {
        store: FakeStore(Mutex::new(vec![agent_record(
            "agent_a",
            "project-a",
            "openai.codex",
        )])),
        filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let scope_a = launch_scope("project-a", "agent_a");
    let l1 = "Precedence: test\n- [l1.scope | topic=scope | strength=safety] bounded.\n";

    let prepared =
        dir::prepare_portable_agent_dir(state.as_ref(), root.path(), &scope_a, "openai.codex")
            .unwrap();

    // Swap intermediate directory `agent-state/agent_a` for a symlink to `outside` after preparation.
    let agent_dir = root.path().join("agent-state/agent_a");
    let moved_dir = root.path().join("agent-state/agent_a.moved");
    std::fs::rename(&agent_dir, &moved_dir).unwrap();
    crate::link_fixture::security_redirect(outside.path(), &agent_dir).unwrap();

    let err = stage_in_prepared(prepared, "AGENTS.md", l1)
        .err()
        .expect("swapped intermediate directory must refuse write");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(
        !outside.path().join("codex/AGENTS.md").exists(),
        "staging must never write through a post-preparation symlink swap"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn portable_staging_restricts_existing_group_and_other_readable_directories() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let state = Arc::new(FakeState {
        store: FakeStore(Mutex::new(vec![
            agent_record("agent_a", "project-a", "openai.codex"),
            agent_record("agent_b", "project-a", "openai.codex"),
        ])),
        filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let base = root.path().join("agent-state");
    let agent_a = base.join("agent_a");
    let codex_a = agent_a.join("codex");
    std::fs::create_dir_all(&codex_a).unwrap();
    std::fs::write(agent_a.join(".project"), "project-a").unwrap();
    std::fs::set_permissions(
        agent_a.join(".project"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    for dir_path in [&base, &agent_a, &codex_a] {
        std::fs::set_permissions(dir_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(
            std::fs::metadata(dir_path).unwrap().permissions().mode() & 0o077,
            0,
            "precondition: directory starts group/other-readable"
        );
    }

    let l1 = "Precedence: test\n- [l1.scope | topic=scope | strength=safety] bounded.\n";
    let staged_a = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &launch_scope("project-a", "agent_a"),
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .expect("owned loose directory must be restricted to 0700 and staged");
    for dir_path in [&base, &agent_a, &codex_a] {
        assert_eq!(
            std::fs::metadata(dir_path).unwrap().permissions().mode() & 0o7777,
            0o700,
            "existing directory {} must be restricted to 0700",
            dir_path.display()
        );
    }
    assert_eq!(
        std::fs::metadata(staged_a.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
    staged_a.finish().unwrap();

    // Newly created directories are also created private (0700).
    let staged_b = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &launch_scope("project-a", "agent_b"),
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .unwrap();
    for dir_path in [base.join("agent_b"), base.join("agent_b/codex")] {
        assert_eq!(
            std::fs::metadata(&dir_path).unwrap().permissions().mode() & 0o7777,
            0o700,
            "new directory {} must be 0700",
            dir_path.display()
        );
    }
    staged_b.finish().unwrap();
}

#[cfg(windows)]
#[test]
fn windows_portable_staging_refuses_intermediate_directory_swapped_for_junction_after_preparation()
{
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("codex")).unwrap();
    let state = Arc::new(FakeState {
        store: FakeStore(Mutex::new(vec![agent_record(
            "agent_a",
            "project-a",
            "openai.codex",
        )])),
        filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let scope_a = launch_scope("project-a", "agent_a");
    let l1 = "Precedence: test\n- [l1.scope | topic=scope | strength=safety] bounded.\n";

    let prepared =
        dir::prepare_portable_agent_dir(state.as_ref(), root.path(), &scope_a, "openai.codex")
            .unwrap();

    let agent_dir = root.path().join("agent-state").join("agent_a");
    let moved_dir = root.path().join("agent-state").join("agent_a.moved");
    match std::fs::rename(&agent_dir, &moved_dir) {
        Err(error) => {
            assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
            assert!(agent_dir.is_dir());
            assert!(!moved_dir.exists());
            let staged = stage_in_prepared(prepared, "AGENTS.md", l1).unwrap();
            assert!(agent_dir.join("codex").join("AGENTS.md").is_file());
            staged.finish().unwrap();
        }
        Ok(()) => {
            crate::link_fixture::security_redirect(outside.path(), &agent_dir).unwrap();
            let result = stage_in_prepared(prepared, "AGENTS.md", l1);
            let _ = std::fs::remove_dir(&agent_dir);
            let err = result
                .err()
                .expect("swapped intermediate directory must refuse write");
            assert_eq!(err.code, ErrorCode::Forbidden);
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("l1_staging_dir_invalid".into()))
            );
            assert_eq!(
                err.details.get("check"),
                Some(&JsonValue::String("reparse".into()))
            );
        }
    }
    assert!(
        !outside.path().join("codex").join("AGENTS.md").exists(),
        "staging must never write through a post-preparation junction swap"
    );
}

#[cfg(windows)]
#[test]
fn windows_portable_staging_releases_prepared_directory_handles() {
    let root = tempfile::tempdir().unwrap();
    let state = Arc::new(FakeState {
        store: FakeStore(Mutex::new(vec![agent_record(
            "agent_a",
            "project-a",
            "openai.codex",
        )])),
        filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let scope = launch_scope("project-a", "agent_a");
    let prepared =
        dir::prepare_portable_agent_dir(state.as_ref(), root.path(), &scope, "openai.codex")
            .unwrap();
    drop(prepared);
    let agent_dir = root.path().join("agent-state").join("agent_a");
    let moved_dir = root.path().join("agent-state").join("agent_a.moved");
    std::fs::rename(agent_dir, moved_dir).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_portable_staging_creates_and_restricts_owner_only_directories() {
    let grant_everyone_read = |path: &Path, grant: &str| {
        let output = std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/grant", grant])
            .output()
            .expect("run icacls.exe");
        assert!(
            output.status.success(),
            "icacls.exe failed on {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let assert_owner_only = |path: &Path| {
        let file = crate::fs_identity::open_no_follow(path).expect("open path for ACL check");
        crate::fs_login_windows::verify_owner_only(&file).unwrap_or_else(|err| {
            panic!("expected owner-only ACL on {}: {err:?}", path.display());
        });
    };
    let assert_not_owner_only = |path: &Path| {
        let file = crate::fs_identity::open_no_follow(path).expect("open path for ACL check");
        assert!(
            crate::fs_login_windows::verify_owner_only(&file).is_err(),
            "precondition: {} must not be owner-only before staging",
            path.display()
        );
    };

    let root = tempfile::tempdir().unwrap();
    grant_everyone_read(root.path(), "*S-1-1-0:(OI)(CI)(R)");
    let base = root.path().join("agent-state");
    std::fs::create_dir(&base).unwrap();
    grant_everyone_read(&base, "*S-1-1-0:(OI)(CI)(R)");
    assert_not_owner_only(&base);

    let state = Arc::new(FakeState {
        store: FakeStore(Mutex::new(vec![agent_record(
            "agent_a",
            "project-a",
            "openai.codex",
        )])),
        filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let scope_a = launch_scope("project-a", "agent_a");
    let l1 = "Precedence: test\n- [l1.scope | topic=scope | strength=safety] bounded.\n";

    // Existing permissive `agent-state` is restricted to owner-only, and new subdirs/files
    // do not inherit permissive ACEs from `root`.
    let staged = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .expect("existing permissive directory owned by current user must be restricted");
    let agent_a = base.join("agent_a");
    let codex_a = agent_a.join("codex");
    let project_marker = agent_a.join(".project");
    for path in [
        base.as_path(),
        agent_a.as_path(),
        codex_a.as_path(),
        project_marker.as_path(),
        staged.path(),
    ] {
        assert_owner_only(path);
    }
    staged.finish().unwrap();

    // Widening existing `agent_a` and `codex` directories again is tightened back to owner-only.
    grant_everyone_read(&agent_a, "*S-1-1-0:(R)");
    grant_everyone_read(&codex_a, "*S-1-1-0:(R)");
    assert_not_owner_only(&agent_a);
    assert_not_owner_only(&codex_a);
    let staged2 = stage_for_agent_portable(
        state.as_ref(),
        root.path(),
        &scope_a,
        "openai.codex",
        "AGENTS.md",
        l1,
    )
    .expect("re-widened existing directories must be restricted again");
    assert_owner_only(&agent_a);
    assert_owner_only(&codex_a);
    assert_owner_only(staged2.path());
    staged2.finish().unwrap();
}

#[test]
fn pmg26_staged_target_changed() {
    for original in [false, true] {
        for replace in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("AGENTS.md");
            if original {
                std::fs::write(&target, vec![b'A'; MAX_EXISTING_BYTES]).unwrap();
            }
            let staged = stage_in_dir(dir.path(), "AGENTS.md", "staged").unwrap();
            if replace {
                let new = dir.path().join("replacement");
                std::fs::write(&new, "edited").unwrap();
                std::fs::rename(new, &target).unwrap();
            } else {
                std::fs::write(&target, "edited").unwrap();
            }
            let result = staged.finish();
            assert_eq!(
                std::fs::read_to_string(&target).ok().as_deref(),
                Some("edited")
            );
            assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
            // A later turn must still publish fresh instructions. The
            // concurrent writer becomes the new restore point.
            let next = stage_in_dir(dir.path(), "AGENTS.md", "next").unwrap();
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "next");
            next.finish().unwrap();
            if original {
                let saved = std::fs::read(dir.path().join(".wefton-l1-AGENTS.md.restore.conflict"))
                    .unwrap();
                assert!(saved.ends_with(&vec![b'A'; MAX_EXISTING_BYTES]));
            }
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "edited");
        }
    }
}

#[test]
fn pmg26_stage_restart() {
    const CHILD: &str = "WEFTON_TEST_L1_STAGE_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let _staged = stage_in_dir(Path::new(&path), "AGENTS.md", "abandoned").unwrap();
        std::process::exit(23);
    }
    for original in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("AGENTS.md");
        let bytes = vec![0xff; MAX_EXISTING_BYTES];
        if original {
            std::fs::write(&target, &bytes).unwrap();
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("pmg26_stage_restart")
            .env(CHILD, dir.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(23));
        assert_eq!(std::fs::read(&target).unwrap(), b"abandoned");
        for _ in 0..2 {
            stage_in_dir(dir.path(), "AGENTS.md", "next")
                .unwrap()
                .finish()
                .unwrap();
            if original {
                assert!(std::fs::read(&target).unwrap() == bytes);
            } else {
                assert!(!target.exists());
            }
        }
    }
}

#[test]
fn pmg26_stage_busy_and_failed_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let target = dir.path().join("AGENTS.md");
    std::fs::write(&target, "before").unwrap();
    let mut first = stage_in_dir(dir.path(), "AGENTS.md", "first").unwrap();
    assert_eq!(
        stage_in_dir(dir.path(), "AGENTS.md", "competing")
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    );
    stage_in_dir(other.path(), "AGENTS.md", "independent")
        .unwrap()
        .finish()
        .unwrap();
    let pending = dir.path().join(".wefton-l1-AGENTS.md.restore");
    let hidden = dir.path().join("held");
    std::fs::rename(&pending, &hidden).unwrap();
    assert!(first.cleanup_inner().is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
    std::fs::rename(hidden, pending).unwrap();
    drop(first);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "before");
}

#[cfg(windows)]
#[test]
fn windows_stage_private_files_and_refuse_untrusted_writer() {
    let dir = tempfile::tempdir().unwrap();
    let grant = |path: &Path, permission: &str| {
        let output = std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/grant", permission])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "icacls failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    // A readable inherited ACL is normal, but the new files must not inherit it.
    grant(dir.path(), "*S-1-1-0:(OI)(CI)(R)");
    let target = dir.path().join("AGENTS.md");
    std::fs::write(&target, b"original").unwrap();
    let staged = stage_in_dir(dir.path(), "AGENTS.md", "private instructions").unwrap();
    for path in [
        &target,
        &dir.path().join(".wefton-l1.lock"),
        &dir.path().join(".wefton-l1-AGENTS.md.restore"),
    ] {
        let file = crate::fs_identity::open_no_follow(path).unwrap();
        crate::fs_login_windows::verify_owner_only(&file).unwrap();
    }
    staged.finish().unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"original");
    grant(&target, "*S-1-1-0:(M)");
    let err = stage_in_dir(dir.path(), "AGENTS.md", "refused")
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(
        err.details.get("check"),
        Some(&JsonValue::String("acl".into()))
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"original");
}

#[cfg(windows)]
#[test]
fn windows_staging_allows_user_parent_move_and_refuses_replacement() {
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("project");
    let moved = root.path().join("moved");
    let dir = parent.join("data").join("staging");
    std::fs::create_dir_all(&dir).unwrap();
    let prepared = dir::PreparedStagingDir::for_existing_dir(&dir).unwrap();
    std::fs::rename(&parent, &moved).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let err = prepared.check().unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(
        err.details.get("check"),
        Some(&JsonValue::String("identity".into()))
    );
    std::fs::remove_dir_all(&parent).unwrap();
    std::fs::rename(&moved, &parent).unwrap();

    let mut staged = stage_in_dir(&dir, "AGENTS.md", "turn").unwrap();
    std::fs::rename(&parent, &moved).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "other").unwrap();
    assert_eq!(
        staged.cleanup_inner().unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(std::fs::read(dir.join("AGENTS.md")).unwrap(), b"other");
    std::fs::remove_dir_all(&parent).unwrap();
    std::fs::rename(&moved, &parent).unwrap();
    staged.finish().unwrap();
    assert!(!dir.join("AGENTS.md").exists());
}

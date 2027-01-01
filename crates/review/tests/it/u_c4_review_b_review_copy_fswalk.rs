#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::extra::{DEFAULT_LIST_ROOT, LIST_COPY_BYTES, NEXT_LINK_ERROR};
use review_copy_fakes::*;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::review_copy::CopyRemovalReason;
use wefton_review::review_copy::create_review_copy;
use wefton_review::review_copy::remove_review_copy;
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort, ListedKind};

#[test]
fn fsw_listing_reports_dirent_kinds() {
    let base = fresh_dir("fsw-kinds");
    std::fs::write(base.join("file"), "x").expect("file");
    std::fs::create_dir(base.join("directory")).expect("directory");
    std::fs::write(base.join("directory/value"), "y").expect("nested file");
    plant_link(Path::new("directory"), &base.join("link"), true).expect("link");
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&base).expect("filesystem");
    let pinned = fs.checked_path(&base, false).expect("pin");
    let identity = pinned.identity().expect("identity");
    pinned.close().expect("close pin");
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: base.path().to_path_buf(),
            authorized_identity: identity,
        })
        .expect("boundary");
    let mut entries = boundary.list_entries(Path::new("")).expect("typed listing");
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let pairs: Vec<_> = entries
        .into_iter()
        .map(|entry| (entry.name, entry.kind))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (PathBuf::from("directory"), ListedKind::Directory),
            (PathBuf::from("file"), ListedKind::File),
            (PathBuf::from("link"), ListedKind::Symlink)
        ]
    );
    boundary.close().expect("close boundary");
    let state = make_state();
    let data = fresh_dir("fsw-kinds-data");
    let work = base.join("archive-work");
    std::fs::create_dir_all(work.join("directory")).expect("archive directory");
    std::fs::write(work.join("file"), "x").expect("archive file");
    std::fs::write(work.join("directory/value"), "y").expect("archive nested file");
    plant_archive_link(Path::new("directory"), &work.join("link"), true);
    let copy = create_ok(&state, &data, &work, "fsw_kinds", "agent_r", 1);
    assert_eq!(copy.copied_bytes, 2);
    assert_copied_link(&copy.dir.join("link"), "directory");
    rm(&data);
    rm(&base);
}

#[test]
fn fsw_directory_swap_refuses_before_copy() {
    let state = make_state();
    let base = fresh_dir("fsw-swap");
    let work = base.join("worker");
    let data = base.join("data");
    let outside = base.join("outside");
    std::fs::create_dir_all(work.join("nested")).expect("nested");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(work.join("nested/value"), "reviewed").expect("worker");
    std::fs::write(outside.join("value"), "outside-sentinel").expect("outside file");
    ensure_git_repo(&work);
    commit_all(&work, "swap base");

    let saved = base.join("saved-nested");
    std::fs::rename(work.join("nested"), &saved).expect("swap nested away");
    plant_link(&outside, &work.join("nested"), true).expect("plant outside link");
    watch_outside_reads(&work, &outside.join("value"));
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq_bare(&data, &work, "fsw_swap", "agent_r", 1, 1024 * 1024),
    )
    .expect("archive of the committed state");
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("nested/value")).expect("copied value"),
        "reviewed"
    );
    assert_eq!(outside_bytes_read(), 0, "swap must read no outside bytes");
    assert_eq!(
        std::fs::read_to_string(outside.join("value")).expect("outside intact"),
        "outside-sentinel"
    );
    let copies = copies_of(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds");
    let _ = std::fs::rename(&saved, work.join("nested"));
    rm(&base);
}

#[test]
fn fsw_listed_symlink_rebased() {
    use std::sync::Arc;
    use std::time::Duration;
    use wefton_review::review_copy::{CreateCopyRequest, archive_copy::review_copies_with_git};
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

    let (_base, data, work) = setup_tree(&[("c/value", "reviewed")]);
    std::fs::create_dir_all(&data).expect("data root");
    #[cfg(unix)]
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&data, vec![]).expect("credentials");
    #[cfg(windows)]
    let credentials = UnusedCredentials;
    let project = "project_00000000000000000000000000000001";
    let timeout = Duration::from_secs(2);
    let state = Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.clone(),
            lock_timeout: timeout,
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: timeout,
            max_segment_bytes: 4096,
        }),
        Box::new(
            wefton_host_state::fs_boundary::host_filesystem_adapter(&data).expect("filesystem"),
        ),
        Box::new(credentials),
    ));
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: Default::default(),
            },
        )
        .expect("project");
    std::fs::create_dir_all(work.join("a")).expect("link parent");
    plant_archive_link(Path::new("../c/value"), &work.join("a/link"), false);
    ensure_git_repo(&work);
    commit_worktree(&work);
    let copies = review_copies_with_git(
        state,
        project.into(),
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let copy = create_review_copy(
        &copies,
        &CreateCopyRequest {
            data_dir: data.clone(),
            worktree: work.clone(),
            task_id: "task_00000000000000000000000000000001".into(),
            reviewer_agent_id: "agent_00000000000000000000000000000001".into(),
            report_revision: 1,
            max_bytes: 1024 * 1024,
        },
    )
    .expect("create review copy with native adapters");
    assert_eq!(copy.copied_bytes, 8);
    if copy.skipped_symlinks.is_empty() {
        assert_copied_link(
            &copy.dir.join("a/link"),
            if cfg!(windows) {
                "..\\c\\value"
            } else {
                "../c/value"
            },
        );
        assert_eq!(
            std::fs::read(copy.dir.join("a/link")).expect("linked copy"),
            b"reviewed"
        );
    } else {
        assert_eq!(copy.skipped_symlinks, vec!["a/link"]);
        assert_skipped_file_link(&copy, "a/link", "c/value", b"reviewed");
    }
    make_writable_tree(&copy.root_dir);
    rm(&data);
    rm(&work);
}

#[cfg(windows)]
struct UnusedCredentials;

#[cfg(windows)]
impl wefton_state_ports::credentials::CredentialPort for UnusedCredentials {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("review-copy creation never saves credentials")
    }

    fn acquire(
        &self,
        _: &wefton_state_ports::credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("review-copy creation never acquires credentials")
    }
}

#[test]
fn fsw_listed_unsafe_links_are_skipped() {
    let state = make_state();
    let base = fresh_dir("fsw-skips");
    let data = base.join("data");
    let work = base.join("worker");
    let outside = base.join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(outside.join("value"), "outside-sentinel").expect("outside file");
    std::fs::create_dir_all(&work).expect("work dir");
    plant_archive_link(&outside.join("value"), &work.join("outside"), false);
    plant_archive_link(Path::new("missing"), &work.join("dangling"), false);
    plant_archive_link(Path::new("cycle"), &work.join("cycle"), false);
    plant_archive_link(Path::new(".git/config"), &work.join("metadata"), false);
    let copy = create_ok(&state, &data, &work, "fsw_skips", "agent_r", 1);
    assert_eq!(
        copy.skipped_symlinks,
        vec!["cycle", "dangling", "metadata", "outside"]
    );
    assert_eq!(copy.copied_bytes, 0);
    for name in ["cycle", "dangling", "metadata", "outside"] {
        assert_eq!(
            std::fs::symlink_metadata(copy.dir.join(name))
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("value")).expect("outside intact"),
        "outside-sentinel"
    );
    rm(&base);
}

#[test]
fn fsw_default_listing_refuses_closed() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("value", "reviewed")]);
    DEFAULT_LIST_ROOT.with(|slot| *slot.borrow_mut() = Some(work.clone()));
    let fs = FakeFilesystem;
    let pin = fs.checked_path(&work, false).expect("pin worktree");
    let identity = pin.identity().expect("worktree identity");
    pin.close().expect("close pin");
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: work.clone(),
            authorized_identity: identity,
        })
        .expect("default boundary");
    let direct = boundary
        .list_entries(Path::new(""))
        .expect_err("default listing unsupported");
    assert_eq!(direct.code, ErrorCode::Unsupported);
    assert!(
        direct.message == "list_entries is unsupported",
        "default listing message matches"
    );
    assert!(
        direct.details == std::collections::BTreeMap::new(),
        "default listing has no details"
    );
    boundary.close().expect("close default boundary");
    assert_eq!(
        std::fs::read_to_string(work.join("value")).expect("source intact"),
        "reviewed"
    );
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq(&data, &work, "fsw_default", "agent_r", 1, 1024 * 1024),
    )
    .expect("archive does not need the listing port");
    DEFAULT_LIST_ROOT.with(|slot| *slot.borrow_mut() = None);
    assert_eq!(copy.copied_bytes, 8);
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("value")).expect("copied value"),
        "reviewed"
    );
    let copies = copies_of(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds");
    rm(&data);
    rm(&work);
}

#[test]
fn fsw_listed_files_and_directories_copy() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("top", "top"), ("nested/value", "nested")]);
    let copy = create_ok(&state, &data, &work, "fsw_files", "agent_r", 1);
    assert_eq!(copy.copied_bytes, 9);
    assert_eq!(copy.skipped_symlinks, Vec::<String>::new());
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("top")).expect("top copy"),
        "top"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("nested/value")).expect("nested copy"),
        "nested"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn fsw_link_creation_other_error_propagates() {
    let state = make_state();
    let (_base, data, work) = setup_git_tree(&[("target", "reviewed")]);
    stage_git_symlink(&work, "alias", "target");
    commit_index(&work, "link");
    NEXT_LINK_ERROR
        .with(|slot| *slot.borrow_mut() = Some((ErrorCode::IoError, "IO_ERROR".to_string())));
    LIST_COPY_BYTES.with(|count| count.set(0));
    let error = create_review_copy(
        &copies_of(&state),
        &mkreq_bare(&data, &work, "fsw_io", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("link error propagates");
    assert_eq!(LIST_COPY_BYTES.with(|count| count.get()), 8);
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        error.message == "fake link creation failed",
        "link error message matches"
    );
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("IO_ERROR".to_string())),
        "link error reason matches"
    );
    assert!(
        std::fs::read_dir(data.join("review-copies"))
            .expect("root listing")
            .next()
            .is_none()
    );
    NEXT_LINK_ERROR
        .with(|slot| *slot.borrow_mut() = Some((ErrorCode::InvalidInput, "EUNSAFE".into())));
    let rejected = create_review_copy(
        &copies_of(&state),
        &mkreq_bare(&data, &work, "fsw_io", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("invalid link name rejected");
    assert!(
        rejected.message.contains("alias")
            && rejected.message.contains("fake link creation failed")
    );
    assert_eq!(
        rejected.details.get("reason"),
        Some(&JsonValue::String("EUNSAFE".into()))
    );
    rm(&data);
    rm(&work);
}

#[test]
fn fsw_link_creation_permission_policy() {
    for reason in ["EPERM", "EACCES"] {
        let state = make_state();
        let (_base, data, work) = setup_git_tree(&[("target", "reviewed")]);
        stage_git_symlink(&work, "alias", "target");
        commit_index(&work, "link");
        NEXT_LINK_ERROR
            .with(|slot| *slot.borrow_mut() = Some((ErrorCode::Forbidden, reason.to_string())));
        LIST_COPY_BYTES.with(|count| count.set(0));
        let result = create_review_copy(
            &copies_of(&state),
            &mkreq_bare(&data, &work, "fsw_permission", "agent_r", 1, 1024 * 1024),
        );
        let error = result.expect_err("untyped permission error propagates");
        assert_eq!(LIST_COPY_BYTES.with(|count| count.get()), 8);
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(error.message, "fake link creation failed");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.to_string())),
            "permission reason preserved"
        );
        rm(&data);
        rm(&work);
    }
}

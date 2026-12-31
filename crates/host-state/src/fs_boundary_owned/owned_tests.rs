//! Tests for owned entries of the native filesystem boundary.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::fs_identity::symlink_privilege_available;
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary};

    #[cfg(any(target_os = "linux", windows))]
    fn publish_fixture() -> (tempfile::TempDir, HostBoundary) {
        let root = tempfile::tempdir().expect("temporary root");
        let identity = crate::fs_identity::checked_path(root.path(), false)
            .expect("checked root")
            .identity()
            .expect("root identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.path().to_path_buf(),
            authorized_identity: identity,
        })
        .expect("boundary");
        (root, boundary)
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn publish_refuses_existing_target_preserving_both_files() {
        let (root, boundary) = publish_fixture();
        let mut source =
            create_file(&boundary, Path::new("staged"), b"staged", 0o600).expect("source");
        let mut destination =
            new_rename_destination(&boundary, Path::new("final")).expect("destination");
        std::fs::write(root.path().join("final"), b"existing").expect("racing target");
        let error = source.rename(destination.as_mut()).expect_err("collision");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("EEXIST".into()))
        );
        assert_eq!(
            std::fs::read(root.path().join("staged")).unwrap(),
            b"staged"
        );
        assert_eq!(
            std::fs::read(root.path().join("final")).unwrap(),
            b"existing"
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn publish_concurrent_same_target_has_one_winner() {
        let (root, boundary) = publish_fixture();
        let a = create_file(&boundary, Path::new("a"), b"a", 0o600).expect("source a");
        let b = create_file(&boundary, Path::new("b"), b"b", 0o600).expect("source b");
        let da = new_rename_destination(&boundary, Path::new("final")).expect("destination a");
        let db = new_rename_destination(&boundary, Path::new("final")).expect("destination b");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let run = |mut source: Box<dyn OwnedEntry>, mut dest: Box<dyn RenameDestination>| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                source.rename(dest.as_mut())
            })
        };
        let one = run(a, da);
        let two = run(b, db);
        let results = [one.join().expect("thread a"), two.join().expect("thread b")];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        let error = results
            .iter()
            .find_map(|result| result.as_ref().err())
            .expect("loser");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("EEXIST".into()))
        );
        let final_bytes = std::fs::read(root.path().join("final")).unwrap();
        let (loser, expected) = if final_bytes == b"a" {
            ("b", &b"b"[..])
        } else {
            assert_eq!(final_bytes, b"b");
            ("a", &b"a"[..])
        };
        assert_eq!(std::fs::read(root.path().join(loser)).unwrap(), expected);
    }

    #[cfg(windows)]
    #[test]
    fn windows_private_file_restage_preserves_identity_and_replaces_owned_target() {
        use std::os::windows::fs::FileTimesExt;

        let (root, boundary) = publish_fixture();
        let final_path = root.path().join("final");
        let old = std::fs::File::create(&final_path).unwrap();
        old.set_times(
            std::fs::FileTimes::new()
                .set_created(std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800)),
        )
        .unwrap();
        drop(old);
        std::fs::remove_file(&final_path).unwrap();

        let mut first = create_file(&boundary, Path::new("first"), b"first", 0o600).unwrap();
        let first_id = first.identity();
        let mut destination = new_rename_destination(&boundary, Path::new("final")).unwrap();
        first.rename(destination.as_mut()).unwrap();
        assert_eq!(first.identity(), first_id);
        assert_eq!(boundary.stat(Path::new("final")).unwrap(), Some(first_id));
        assert_eq!(std::fs::read(&final_path).unwrap(), b"first");

        let mut second = create_file(&boundary, Path::new("second"), b"second", 0o600).unwrap();
        second.rename(first.as_mut()).unwrap();
        assert_eq!(
            boundary.stat(Path::new("final")).unwrap(),
            Some(second.identity())
        );
        assert_eq!(std::fs::read(&final_path).unwrap(), b"second");
    }

    #[cfg(windows)]
    #[test]
    fn windows_directory_publish_refuses_collision_and_moves_when_absent() {
        let (root, boundary) = publish_fixture();
        let source = root.path().join("source");
        let target = root.path().join("target");
        std::fs::create_dir(&source).unwrap();
        let lease = |name: &str, allow_missing| {
            boundary
                .make_lease(
                    Path::new(name),
                    &LeaseOptions {
                        allow_missing,
                        directory: false,
                    },
                )
                .unwrap()
        };
        let from = lease("source", false);
        let to = lease("target", true);
        // Race the actual no-replace operation after acquiring the absent slot.
        std::fs::create_dir(&target).unwrap();
        assert!(matches!(from.rename_to(&to), Err(e) if e.code == ErrorCode::Conflict));
        assert!(source.is_dir() && target.is_dir());
        std::fs::remove_dir(&target).unwrap();
        from.rename_to(&to).unwrap().check().unwrap();
        assert!(!source.exists() && target.is_dir());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn restrict_refuses_a_directory_replaced_after_validation() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("wefton-restrict-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("runtimes")).expect("fixture");
        std::fs::set_permissions(
            root.join("runtimes"),
            std::fs::Permissions::from_mode(0o777),
        )
        .expect("loose");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root identity"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let swap_root = root.clone();
        tests_hook::AFTER_RESTRICT.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::rename(swap_root.join("runtimes"), swap_root.join("runtimes.old"))
                    .expect("move validated directory away");
                std::fs::create_dir(swap_root.join("runtimes")).expect("replacement");
            }));
        });
        let result = restrict_directory_to_owner(&boundary, Path::new("runtimes"));
        tests_hook::AFTER_RESTRICT.with(|hook| *hook.borrow_mut() = None);
        assert!(result.is_err(), "a replaced directory must be refused");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn restrict_without_a_swap_tightens_and_succeeds() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("wefton-restrict-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("runtimes")).expect("fixture");
        std::fs::set_permissions(
            root.join("runtimes"),
            std::fs::Permissions::from_mode(0o777),
        )
        .expect("loose");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root identity"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        restrict_directory_to_owner(&boundary, Path::new("runtimes"))
            .unwrap_or_else(|_| panic!("ok"));
        let mode = std::fs::metadata(root.join("runtimes"))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn listing(path: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(path)
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn owned_remove_staged_symlink_mismatch_restores_original_name() {
        if !symlink_privilege_available() {
            eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("wefton-owned-link-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        std::fs::write(root.join("file"), b"original").expect("original");
        std::fs::write(root.join("target"), b"target").expect("target");
        #[cfg(windows)]
        std::fs::create_dir(root.join("target-directory")).expect("target directory");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root identity"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let lease = boundary
            .make_lease(
                Path::new("file"),
                &LeaseOptions {
                    allow_missing: false,
                    directory: false,
                },
            )
            .unwrap_or_else(|_| panic!("lease"));
        let identity = lease.identity().expect("identity");
        let entry = Box::new(HostOwned {
            lease,
            identity,
            boundary,
            relative: PathBuf::from("file"),
        });
        let snapshot = std::cell::RefCell::new(Vec::new());
        let result = entry.remove_with(|| {
            std::fs::rename(root.join("file"), root.join("moved-original")).expect("move original");
            #[cfg(unix)]
            let target = Path::new("target");
            #[cfg(windows)]
            let target = &root.join("target-directory");
            crate::link_fixture::security_redirect(target, &root.join("file"))
                .expect("replacement link");
            *snapshot.borrow_mut() = listing(&root);
        });
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
            && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
        );
        assert!(crate::fs_boundary::is_link(
            &std::fs::symlink_metadata(root.join("file")).expect("link")
        ));
        assert!(listing(&root) == *snapshot.borrow());
        assert!(std::fs::read(root.join("moved-original")).expect("original") == b"original");
        assert!(std::fs::read(root.join("target")).expect("target") == b"target");
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn remove_link_staged_file_mismatch_restores_original_name() {
        if !symlink_privilege_available() {
            eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("wefton-link-file-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        std::fs::write(root.join("target"), b"target").expect("target");
        #[cfg(windows)]
        std::fs::create_dir(root.join("target-directory")).expect("target directory");
        #[cfg(unix)]
        let target = Path::new("target");
        #[cfg(windows)]
        let target = &root.join("target-directory");
        crate::link_fixture::security_redirect(target, &root.join("link")).expect("link");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root identity"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let lease = boundary
            .make_lease(
                Path::new(""),
                &LeaseOptions {
                    allow_missing: false,
                    directory: true,
                },
            )
            .unwrap_or_else(|_| panic!("lease"));
        let snapshot = std::cell::RefCell::new(Vec::new());
        let result = remove_link_with(&lease, OsStr::new("link"), || {
            std::fs::rename(root.join("link"), root.join("moved-link")).expect("move link");
            std::fs::write(root.join("link"), b"replacement").expect("replacement");
            *snapshot.borrow_mut() = listing(&root);
        });
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
            && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
        );
        assert!(listing(&root) == *snapshot.borrow());
        assert!(std::fs::read(root.join("link")).expect("replacement") == b"replacement");
        assert!(std::fs::read(root.join("target")).expect("target") == b"target");
        assert!(crate::fs_boundary::is_link(
            &std::fs::symlink_metadata(root.join("moved-link")).expect("link")
        ));
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn staged_identity_mismatch_restores_original_name() {
        let root = std::env::temp_dir().join(format!("wefton-fsb2-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create fixture");
        std::fs::write(root.join("file"), b"keep").expect("write fixture");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root lease"))
            .identity()
            .expect("root identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let lease = boundary
            .make_lease(
                Path::new("file"),
                &LeaseOptions {
                    allow_missing: false,
                    directory: false,
                },
            )
            .unwrap_or_else(|_| panic!("file lease"));
        let entry = Box::new(HostOwned {
            lease,
            identity: boundary.identity(),
            boundary: boundary.clone(),
            relative: PathBuf::from("file"),
        });
        let mut before: Vec<_> = std::fs::read_dir(&root)
            .expect("list")
            .map(|item| item.expect("entry").file_name())
            .collect();
        before.sort();
        assert!(
            matches!(entry.remove(), Err(ref error) if error.code == ErrorCode::Forbidden
            && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
        );
        let mut after: Vec<_> = std::fs::read_dir(&root)
            .expect("list")
            .map(|item| item.expect("entry").file_name())
            .collect();
        after.sort();
        assert!(before == after);
        assert!(std::fs::read(root.join("file")).expect("read fixture") == b"keep");
        std::fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn restore_refuses_occupied_original() {
        let root =
            std::env::temp_dir().join(format!("wefton-fsb2-occupied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create fixture");
        std::fs::write(root.join("file"), b"original").expect("write fixture");
        let lease = crate::fs_identity::checked_path(&root.join("file"), false)
            .unwrap_or_else(|_| panic!("lease"));
        let expected = lease.identity().expect("identity");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root lease"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let held = boundary
            .make_lease(
                Path::new("file"),
                &LeaseOptions {
                    allow_missing: false,
                    directory: false,
                },
            )
            .unwrap_or_else(|_| panic!("lease"));
        std::fs::rename(root.join("file"), root.join("staged")).expect("stage");
        std::fs::write(root.join("file"), b"replacement").expect("write replacement");
        let before = listing(&root);
        assert!(
            matches!(restore_checked(&held, &root.join("staged"), &expected, || panic!("must not rename")), Err(ref error)
            if error.code == ErrorCode::IoError && error.details.get("reason") == Some(&JsonValue::String("restore_failed".to_string())))
        );
        assert!(listing(&root) == before);
        assert!(std::fs::read(root.join("file")).expect("read replacement") == b"replacement");
        assert!(std::fs::read(root.join("staged")).expect("read staged") == b"original");
        std::fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn restore_preserves_staged_entry_when_rename_fails() {
        let root =
            std::env::temp_dir().join(format!("wefton-fsb2-restore-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create fixture");
        std::fs::write(root.join("file"), b"original").expect("write fixture");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root lease"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let held = boundary
            .make_lease(
                Path::new("file"),
                &LeaseOptions {
                    allow_missing: false,
                    directory: false,
                },
            )
            .unwrap_or_else(|_| panic!("lease"));
        let expected = held.identity().expect("identity");
        std::fs::rename(root.join("file"), root.join("staged")).expect("stage");
        let before = listing(&root);
        assert!(
            matches!(restore_checked(&held, &root.join("staged"), &expected, || Err(std::io::Error::other("forced"))), Err(ref error)
            if error.code == ErrorCode::IoError && error.details.get("reason") == Some(&JsonValue::String("restore_failed".to_string())))
        );
        assert!(listing(&root) == before);
        assert!(!root.join("file").exists());
        assert!(std::fs::read(root.join("staged")).expect("read staged") == b"original");
        std::fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn sync_directory_flushes_a_directory_and_refuses_a_missing_one() {
        let root = std::env::temp_dir().join(format!("wefton-syncdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        std::fs::write(root.join("file"), b"x").expect("file");
        sync_directory(&root).expect("directory flush must succeed, not be skipped");
        assert!(sync_directory(&root.join("missing")).is_err());
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn owned_sync_and_remove_make_the_directory_entry_durable() {
        let root =
            std::env::temp_dir().join(format!("wefton-owned-durable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        std::fs::write(root.join("file"), b"data").expect("file");
        let root_id = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root identity"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: root_id,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        let lease = boundary
            .make_lease(
                Path::new("file"),
                &LeaseOptions {
                    allow_missing: false,
                    directory: false,
                },
            )
            .unwrap_or_else(|_| panic!("lease"));
        let identity = lease.identity().expect("identity");
        let mut entry = Box::new(HostOwned {
            lease,
            identity,
            boundary,
            relative: PathBuf::from("file"),
        });
        assert!(
            entry.sync().is_ok(),
            "sync must flush file and directory or fail"
        );
        assert!(entry.remove().is_ok());
        assert!(!root.join("file").exists());
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_noreplace_refuses_existing_name() {
        let root =
            std::env::temp_dir().join(format!("wefton-rename-noreplace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        std::fs::write(root.join("source"), b"source").expect("fixture");
        std::fs::write(root.join("target"), b"target").expect("fixture");
        let before = listing(&root);
        let parent = std::fs::File::open(&root).expect("open parent");
        let result = rustix::fs::renameat_with(
            &parent,
            "source",
            &parent,
            "target",
            rustix::fs::RenameFlags::NOREPLACE,
        );
        assert!(matches!(result, Err(error) if error.raw_os_error() == libc::EEXIST));
        assert!(listing(&root) == before);
        assert!(std::fs::read(root.join("source")).expect("source") == b"source");
        assert!(std::fs::read(root.join("target")).expect("target") == b"target");
        std::fs::remove_dir_all(root).expect("cleanup");
    }
}

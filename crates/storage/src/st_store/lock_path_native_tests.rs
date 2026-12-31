#[path = "../../../host-state/tests/it/link_fixture/mod.rs"]
mod link_fixture;

use super::{Phase, acquire_inner, acquire_with_capability, unsafe_path};
use crate::st_store::{FileStoreOptions, open_file_store};
use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::LockOptions;

fn options() -> LockOptions {
    LockOptions {
        timeout: Duration::ZERO,
        stale_after: Duration::ZERO,
    }
}
#[cfg(windows)]
fn symlink_privilege_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
        std::fs::create_dir(&base).expect("create symlink probe directory");
        std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
        std::fs::create_dir(base.join("target-dir"))
            .expect("create symlink probe target directory");
        let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
            .and_then(|()| std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link")));
        std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
        match result {
            Ok(()) => true,
            Err(error) if error.raw_os_error() == Some(1314) => false,
            Err(error) => panic!("unexpected symlink probe failure: {error}"),
        }
    })
}

fn assert_refused(result: super::LockResult, code: ErrorCode, reason: &str) {
    match result {
        Err(error) => {
            assert_eq!(error.code, code);
            assert_eq!(
                error.details,
                [("reason".to_string(), JsonValue::String(reason.to_string()))].into()
            );
        }
        Ok(_) => panic!("expected refusal"),
    }
}
fn snapshot(base: &Path) -> std::io::Result<Vec<(std::path::PathBuf, Vec<u8>)>> {
    fn visit(
        base: &Path,
        dir: &Path,
        out: &mut Vec<(std::path::PathBuf, Vec<u8>)>,
    ) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let rel = path
                .strip_prefix(base)
                .map_err(std::io::Error::other)?
                .to_path_buf();
            let metadata = std::fs::symlink_metadata(&path)?;
            if wefton_host_state::fs_boundary::is_link(&metadata) {
                out.push((
                    rel,
                    format!("link:{:?}", std::fs::read_link(&path)?).into_bytes(),
                ));
            } else if metadata.is_dir() {
                out.push((rel, b"directory".to_vec()));
                visit(base, &path, out)?;
            } else {
                let mut bytes = b"file:".to_vec();
                bytes.extend(std::fs::read(path)?);
                out.push((rel, bytes));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(base, base, &mut out)?;
    out.sort();
    Ok(out)
}
#[test]
fn native_swap_and_capability_controls() -> std::io::Result<()> {
    #[cfg(windows)]
    if !symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return Ok(());
    }
    let temp = std::env::temp_dir().join(format!("wefton-native-lock-{}", std::process::id()));
    std::fs::create_dir(&temp)?;
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(temp.clone());
    let root = temp.join("root");
    let outside = temp.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::fs::create_dir(root.join("locks"))?;
    let store = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let events = RefCell::new(Vec::new());
    let held = acquire_inner(
        &store,
        Path::new("locks/control.lock"),
        &options(),
        || Ok(()),
        &|p| events.borrow_mut().push(p),
    )
    .map_err(|_| std::io::Error::other("ordinary acquisition refused"))?;
    drop(held);
    assert_eq!(std::fs::read(root.join("locks/control.lock"))?, b"");
    events.borrow_mut().clear();
    let before_unavailable = snapshot(&temp)?;
    assert_refused(
        acquire_with_capability(
            &store,
            Path::new("locks/unavailable.lock"),
            &options(),
            || Ok(()),
            &|p| events.borrow_mut().push(p),
            &|_, _| Ok(false),
        ),
        ErrorCode::Unsupported,
        "filesystem_boundary_unavailable",
    );
    assert_eq!(snapshot(&temp)?, before_unavailable);
    assert!(!root.join("locks/unavailable.lock").exists());
    assert!(!events.borrow().contains(&Phase::Write));
    events.borrow_mut().clear();
    let swapped = std::cell::Cell::new(false);
    let after_swap = RefCell::new(Vec::new());
    let result = acquire_inner(
        &store,
        Path::new("locks/a.lock"),
        &options(),
        || {
            std::fs::rename(root.join("locks"), outside.join("moved"))
                .map_err(|_| unsafe_path())?;
            link_fixture::security_redirect(&outside.join("moved"), &root.join("locks"))
                .map_err(|_| unsafe_path())?;
            *after_swap.borrow_mut() = snapshot(&temp).map_err(|_| unsafe_path())?;
            swapped.set(true);
            Ok(())
        },
        &|p| events.borrow_mut().push(p),
    );
    assert!(
        swapped.get(),
        "UNVERIFIED: native redirect fixture unavailable"
    );
    assert_refused(result, ErrorCode::Forbidden, "EUNSAFE");
    assert!(!events.borrow().contains(&Phase::Write));
    let leaf = outside.join("moved/a.lock");
    let mut expected = after_swap.borrow().clone();
    if leaf.exists() {
        assert_eq!(std::fs::read(&leaf)?, b"");
        expected.push((
            std::path::PathBuf::from("outside/moved/a.lock"),
            b"file:".to_vec(),
        ));
        expected.sort();
    }
    assert_eq!(snapshot(&temp)?, expected);
    assert_eq!(std::fs::read(outside.join("moved/control.lock"))?, b"");
    Ok(())
}

#[test]
fn native_foreign_lock_directory_owner_is_refused() {
    // Use the existing system directory only for a read-only security query.
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let directory = super::open_entry(&system, None, true).unwrap();
    let error = crate::st_store::project_locks::check_directory(
        &directory,
        Path::new("locks/project-a.lock"),
    )
    .unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("lock_dir_foreign_owner".into())
    );
}

#[test]
fn native_unc_lock_roots_are_refused_before_binding() {
    for root in [r"\\server\share\data", r"\\?\UNC\server\share\data"] {
        let store = open_file_store(FileStoreOptions {
            dir: root.into(),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        let error = acquire_inner(
            &store,
            Path::new("locks/project-a.lock"),
            &options(),
            || panic!("unexpected leaf open"),
            &|_| panic!("unexpected share access"),
        )
        .unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("lock_filesystem_unsupported".into())
        );
    }
}

#[cfg(target_os = "linux")]
use std::path::PathBuf;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::setup_store::read_recorded_sandbox;

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))]
            .into_iter()
            .collect(),
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Tree(PathBuf);
    impl Tree {
        fn new() -> Self {
            let mut random = [0; 16];
            getrandom::fill(&mut random).expect("random fixture name");
            let name = random
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let path = std::env::temp_dir().join(format!("wefton-c5-{name}"));
            std::fs::create_dir(&path).expect("create fixture");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("secure fixture");
            Self(path)
        }
        fn write(&self, bytes: &[u8]) -> PathBuf {
            let path = self.0.join("config.json");
            std::fs::write(&path, bytes).expect("write fixture");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("secure fixture file");
            path
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn js_golden_reader_and_root_mismatch() {
        let tree = Tree::new();
        let data = tree.0.join("data-a");
        let sandbox = data.join("sandbox.json");
        let golden = format!(
            "{{\n  \"dataDir\": {},\n  \"sandbox\": {}\n}}\n",
            serde_json::to_string(data.to_str().unwrap()).unwrap(),
            serde_json::to_string(sandbox.to_str().unwrap()).unwrap()
        );
        let file = tree.write(golden.as_bytes());
        assert_eq!(read_recorded_sandbox(&data, &file), Ok(Some(sandbox)));
        assert_eq!(
            read_recorded_sandbox(&tree.0.join("data-b"), &file),
            Err(error(
                ErrorCode::Forbidden,
                "Recorded sandbox data directory mismatch",
                "recorded_sandbox_data_dir_mismatch"
            ))
        );
        assert_eq!(std::fs::read(file).unwrap(), golden.as_bytes());
    }

    #[test]
    fn absence_and_malformed_refuse_without_mutation() {
        let tree = Tree::new();
        let data = tree.0.join("data");
        let file = tree.0.join("config.json");
        assert_eq!(read_recorded_sandbox(&data, &file), Ok(None));
        let bytes = b"{\"dataDir\":\"/a\",\"dataDir\":\"/b\",\"sandbox\":null}";
        tree.write(bytes);
        assert_eq!(
            read_recorded_sandbox(&data, &file),
            Err(error(
                ErrorCode::IntegrityFailure,
                "Invalid recorded sandbox record",
                "recorded_sandbox_malformed"
            ))
        );
        assert_eq!(std::fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn null_mismatch_and_invalid_writer_preserve_file() {
        use wefton_host_state::{
            core_locations::PointerRecord, setup_store::write_recorded_sandbox,
        };
        let tree = Tree::new();
        let data = tree.0.join("data");
        let bytes = format!(
            "{{\"dataDir\":{},\"sandbox\":null}}",
            serde_json::to_string(data.to_str().unwrap()).unwrap()
        );
        let file = tree.write(bytes.as_bytes());
        assert_eq!(read_recorded_sandbox(&data, &file), Ok(None));
        assert_eq!(
            read_recorded_sandbox(&tree.0.join("other"), &file),
            Err(error(
                ErrorCode::Forbidden,
                "Recorded sandbox data directory mismatch",
                "recorded_sandbox_data_dir_mismatch"
            ))
        );
        let invalid = PointerRecord {
            data_dir: PathBuf::from("relative"),
            sandbox: None,
        };
        let before = entries(&tree.0);
        assert_eq!(
            write_recorded_sandbox(&file, &invalid),
            Err(error(
                ErrorCode::InvalidInput,
                "Invalid recorded sandbox input",
                "recorded_sandbox_input_invalid"
            ))
        );
        assert_eq!(std::fs::read(file).unwrap(), bytes.as_bytes());
        assert_eq!(entries(&tree.0), before);
    }

    #[test]
    fn symlink_and_hardlink_refuse() {
        let tree = Tree::new();
        let file = tree.write(b"{}");
        let link = tree.0.join("link");
        crate::link_fixture::fixture_link(
            &file,
            &link,
            wefton_host_state::fs_boundary::LinkKind::File(
                wefton_host_state::fs_boundary::FileFallback::FailClosed,
            ),
        )
        .unwrap();
        let expected = error(
            ErrorCode::Forbidden,
            "Unsafe recorded sandbox path",
            "EUNSAFE",
        );
        assert_eq!(
            read_recorded_sandbox(&tree.0.join("data"), &link),
            Err(expected.clone())
        );
        std::fs::hard_link(&file, tree.0.join("hardlink")).unwrap();
        assert_eq!(
            read_recorded_sandbox(&tree.0.join("data"), &file),
            Err(expected)
        );
        assert_eq!(std::fs::read(file).unwrap(), b"{}");
    }

    fn entries(path: &std::path::Path) -> Vec<std::ffi::OsString> {
        let mut names = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn malformed_matrix_preserves_bytes_and_entries() {
        let tree = Tree::new();
        let malformed = error(
            ErrorCode::IntegrityFailure,
            "Invalid recorded sandbox record",
            "recorded_sandbox_malformed",
        );
        let fixtures: &[&[u8]] = &[
            b"",
            b"\xff",
            b"{",
            b"{}",
            b"[]",
            b"null",
            b"{\"dataDir\":\"/a\"}",
            b"{\"sandbox\":null}",
            b"{\"dataDir\":null,\"sandbox\":null}",
            b"{\"dataDir\":1,\"sandbox\":null}",
            b"{\"dataDir\":true,\"sandbox\":null}",
            b"{\"dataDir\":[],\"sandbox\":null}",
            b"{\"dataDir\":{},\"sandbox\":null}",
            b"{\"dataDir\":\"/a\",\"sandbox\":1}",
            b"{\"dataDir\":\"/a\",\"sandbox\":true}",
            b"{\"sandbox\":null,\"sandbox\":null}",
            b"{\"dataDir\":\"/a\",\"sandbox\":{}}",
            b"{\"dataDir\":\"/a\",\"sandbox\":[]}",
            b"{\"dataDir\":\"relative\",\"sandbox\":null}",
            b"{\"dataDir\":\"/a\",\"sandbox\":\"relative\"}",
            b"{\"dataDir\":\"/a/../b\",\"sandbox\":null}",
            b"{\"dataDir\":\"/a\",\"sandbox\":\"/a/./b\"}",
            b"{\"dataDir\":\"/a\",\"sandbox\":null,\"token\":\"x\"}",
            b"{\"dataDir\":\"/a\",\"dataDir\":\"/a\"}",
            b"{\"dataDir\":\"/a\",\"sandbox\":null} trailing",
            b"{\"dataDir\":\"/sk-abc\",\"sandbox\":null}",
        ];
        for bytes in fixtures {
            let file = tree.write(bytes);
            let before = entries(&tree.0);
            assert_eq!(
                read_recorded_sandbox(&tree.0.join("data"), &file),
                Err(malformed.clone())
            );
            assert_eq!(std::fs::read(&file).unwrap(), *bytes);
            assert_eq!(entries(&tree.0), before);
        }
    }

    #[test]
    fn reader_input_refusals_and_missing_parent() {
        use std::os::unix::ffi::OsStringExt;
        use wefton_host_state::{
            core_locations::PointerRecord, setup_store::write_recorded_sandbox,
        };
        let tree = Tree::new();
        let data = tree.0.join("data");
        let file = tree.write(b"unchanged");
        let before = entries(&tree.0);
        let invalid = error(
            ErrorCode::InvalidInput,
            "Invalid recorded sandbox input",
            "recorded_sandbox_input_invalid",
        );
        let cases = [
            PathBuf::new(),
            PathBuf::from("relative"),
            tree.0.join("a/../b"),
            tree.0.join("a/./b"),
            tree.0.join(std::ffi::OsString::from_vec(vec![0xff])),
            tree.0.join("nul\0name"),
        ];
        for path in cases {
            assert_eq!(read_recorded_sandbox(&path, &file), Err(invalid.clone()));
            assert_eq!(read_recorded_sandbox(&data, &path), Err(invalid.clone()));
            assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
            assert_eq!(entries(&tree.0), before);
        }
        let missing = tree.0.join("one/two/config.json");
        assert_eq!(read_recorded_sandbox(&data, &missing), Ok(None));
        assert_eq!(entries(&tree.0), before);
        let record = PointerRecord {
            data_dir: data.clone(),
            sandbox: None,
        };
        assert_eq!(write_recorded_sandbox(&missing, &record), Ok(()));
        assert_eq!(read_recorded_sandbox(&data, &missing), Ok(None));
        assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
    }

    #[test]
    fn setup_secret_uses_ecmascript_whitespace() {
        use wefton_host_state::{
            core_locations::PointerRecord, setup_store::write_recorded_sandbox,
        };
        let tree = Tree::new();
        let file = tree.write(b"unchanged");
        let before = entries(&tree.0);
        let invalid = error(
            ErrorCode::InvalidInput,
            "Invalid recorded sandbox input",
            "recorded_sandbox_input_invalid",
        );
        let record = PointerRecord {
            data_dir: tree.0.join("Bearer\u{feff}!"),
            sandbox: None,
        };
        assert_eq!(write_recorded_sandbox(&file, &record), Err(invalid));
        assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
        assert_eq!(entries(&tree.0), before);
        let negative = PointerRecord {
            data_dir: tree.0.join("Bearer\u{0085}!"),
            sandbox: None,
        };
        assert_eq!(write_recorded_sandbox(&file, &negative), Ok(()));
        assert_eq!(read_recorded_sandbox(&negative.data_dir, &file), Ok(None));
    }

    #[test]
    fn ecmascript_whitespace_secret_boundaries_preserve_fixture() {
        let tree = Tree::new();
        let file = tree.write(b"unchanged");
        let before = entries(&tree.0);
        let whitespace = [
            '\u{0009}', '\u{000a}', '\u{000b}', '\u{000c}', '\u{000d}', '\u{0020}', '\u{00a0}',
            '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
            '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}',
            '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
        ];
        for (ch, is_whitespace) in whitespace
            .into_iter()
            .map(|ch| (ch, true))
            .chain(['\u{0085}', '\u{200b}'].into_iter().map(|ch| (ch, false)))
        {
            for (component, secret) in [
                (format!("token{ch}:!"), is_whitespace),
                (format!("token:{ch}"), !is_whitespace),
            ] {
                let data = tree.0.join(&component);
                let bytes = format!(
                    "{{\"dataDir\":{},\"sandbox\":null}}",
                    serde_json::to_string(data.to_str().unwrap()).unwrap()
                );
                std::fs::write(&file, bytes.as_bytes()).unwrap();
                let expected = if secret {
                    error(
                        ErrorCode::IntegrityFailure,
                        "Invalid recorded sandbox record",
                        "recorded_sandbox_malformed",
                    )
                } else {
                    error(
                        ErrorCode::Forbidden,
                        "Recorded sandbox data directory mismatch",
                        "recorded_sandbox_data_dir_mismatch",
                    )
                };
                assert_eq!(
                    read_recorded_sandbox(&tree.0.join("other"), &file),
                    Err(expected),
                    "U+{:04X} in {component:?}",
                    ch as u32
                );
                assert_eq!(std::fs::read(&file).unwrap(), bytes.as_bytes());
                assert_eq!(entries(&tree.0), before);
            }
        }
    }

    #[test]
    fn permission_denied_read_is_unreadable() {
        use std::os::unix::fs::MetadataExt;
        let tree = Tree::new();
        let file = tree.write(b"unchanged");
        if std::fs::metadata(&tree.0).unwrap().uid() == 0 {
            eprintln!("SKIP: privileged user bypasses file permissions");
            return;
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let before = entries(&tree.0);
        assert_eq!(
            read_recorded_sandbox(&tree.0.join("data"), &file),
            Err(error(
                ErrorCode::IoError,
                "Cannot read recorded sandbox",
                "recorded_sandbox_unreadable"
            ))
        );
        assert_eq!(entries(&tree.0), before);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
    }

    #[test]
    fn unsafe_entries_leave_fixture_unchanged() {
        let tree = Tree::new();
        let file = tree.write(b"unchanged");
        let data = tree.0.join("data");
        let expected = error(
            ErrorCode::Forbidden,
            "Unsafe recorded sandbox path",
            "EUNSAFE",
        );
        for mode in [0o644, 0o666] {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            let before = entries(&tree.0);
            assert_eq!(read_recorded_sandbox(&data, &file), Err(expected.clone()));
            assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
            assert_eq!(entries(&tree.0), before);
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = tree.0.join("link");
        crate::link_fixture::fixture_link(
            &tree.0,
            &link,
            wefton_host_state::fs_boundary::LinkKind::Directory,
        )
        .unwrap();
        let directory = tree.0.join("directory");
        std::fs::create_dir(&directory).unwrap();
        let hardlink = tree.0.join("hardlink");
        std::fs::hard_link(&file, &hardlink).unwrap();
        let final_link = tree.0.join("final-link");
        crate::link_fixture::fixture_link(
            &file,
            &final_link,
            wefton_host_state::fs_boundary::LinkKind::File(
                wefton_host_state::fs_boundary::FileFallback::FailClosed,
            ),
        )
        .unwrap();
        let fifo = tree.0.join("fifo");
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut child = ChildGuard(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .spawn()
                .unwrap(),
        );
        assert_eq!(child.0.wait().unwrap().code(), Some(0));
        let before = entries(&tree.0);
        for candidate in [
            &file,
            &final_link,
            &directory,
            &fifo,
            &link.join("config.json"),
        ] {
            assert_eq!(
                read_recorded_sandbox(&data, candidate),
                Err(expected.clone())
            );
            assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
            assert_eq!(entries(&tree.0), before);
        }
    }

    #[test]
    fn writable_nonsticky_ancestor_refuses_reader_and_writer() {
        use wefton_host_state::{
            core_locations::PointerRecord, setup_store::write_recorded_sandbox,
        };
        let tree = Tree::new();
        let ancestor = tree.0.join("ancestor");
        let parent = ancestor.join("private");
        std::fs::create_dir(&ancestor).unwrap();
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = parent.join("config.json");
        std::fs::write(&file, b"old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o777)).unwrap();
        let before = entries(&parent);
        let data = tree.0.join("data");
        let expected = error(
            ErrorCode::Forbidden,
            "Unsafe recorded sandbox path",
            "EUNSAFE",
        );
        assert_eq!(read_recorded_sandbox(&data, &file), Err(expected.clone()));
        let record = PointerRecord {
            data_dir: data,
            sandbox: None,
        };
        assert_eq!(write_recorded_sandbox(&file, &record), Err(expected));
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert_eq!(entries(&parent), before);
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(write_recorded_sandbox(&file, &record), Ok(()));
        assert_eq!(read_recorded_sandbox(&record.data_dir, &file), Ok(None));
    }

    #[test]
    fn unsafe_mode_refuses() {
        let tree = Tree::new();
        let file = tree.write(b"{}");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            read_recorded_sandbox(&tree.0.join("data"), &file),
            Err(error(
                ErrorCode::Forbidden,
                "Unsafe recorded sandbox path",
                "EUNSAFE"
            ))
        );
        assert_eq!(std::fs::read(file).unwrap(), b"{}");
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unavailable_boundary() {
    let path = std::env::temp_dir().join("recorded-sandbox");
    assert_eq!(
        read_recorded_sandbox(&path, &path),
        Err(error(
            ErrorCode::Unsupported,
            "Recorded sandbox boundary unavailable",
            "filesystem_boundary_unavailable"
        ))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn writer_round_trip() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use wefton_host_state::{core_locations::PointerRecord, setup_store::write_recorded_sandbox};
    let mut random = [0; 16];
    getrandom::fill(&mut random).unwrap();
    let name = random
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let root = std::env::temp_dir().join(format!("wefton-c5-writer-{name}"));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let file = root.join("config").join("config.json");
    let data = root.join("data");
    let sandbox = data.join("sandbox.json");
    let record = PointerRecord {
        data_dir: data.clone(),
        sandbox: Some(sandbox.clone()),
    };
    assert_eq!(write_recorded_sandbox(&file, &record), Ok(()));
    assert_eq!(
        read_recorded_sandbox(&data, &file),
        Ok(Some(sandbox.clone()))
    );
    let expected = format!(
        "{{\n  \"dataDir\": {},\n  \"sandbox\": {}\n}}\n",
        serde_json::to_string(data.to_str().unwrap()).unwrap(),
        serde_json::to_string(sandbox.to_str().unwrap()).unwrap()
    );
    assert_eq!(std::fs::read(&file).unwrap(), expected.as_bytes());
    let metadata = std::fs::metadata(&file).unwrap();
    assert_eq!(metadata.mode() & 0o7777, 0o600);
    assert_eq!(metadata.nlink(), 1);
    assert_eq!(metadata.uid(), rustix::process::geteuid().as_raw());
}

//! ACCEPTANCE:

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn integration_tests_have_one_entry_point() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .map(|ancestor| ancestor.join("crates"))
        .find(|path| path.is_dir())
        .expect("locate the workspace crates");
    let metadata = wefton_testkit::command_from(env!("CARGO"))
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .current_dir(&crates)
        .output()
        .unwrap();
    assert!(
        metadata.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let mut violations = Vec::new();
    for package in metadata["packages"].as_array().unwrap() {
        let manifest = Path::new(package["manifest_path"].as_str().unwrap());
        let dir = manifest.parent().unwrap();
        if dir.parent() != Some(crates.as_path())
            || matches!(
                dir.file_name().and_then(|name| name.to_str()),
                Some("storage" | "context-index" | "library")
            )
        {
            continue;
        }
        let entry = dir.join("tests/it/main.rs");
        let crate_name = package["name"].as_str().unwrap();
        let targets = package["targets"].as_array().unwrap();
        let tests: Vec<(String, PathBuf)> = targets
            .iter()
            .filter(|target| {
                target["kind"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|kind| kind == "test")
            })
            .map(|target| {
                (
                    target["name"].as_str().unwrap().to_string(),
                    PathBuf::from(target["src_path"].as_str().unwrap()),
                )
            })
            .collect();
        if !targets_ok(crate_name, dir, &entry, &tests) {
            violations.push(format!(
                "{}: expected one tests/it/main.rs target, found {}",
                dir.display(),
                tests.len()
            ));
        }
        if crate_name == "wefton" {
            violations.extend(winlift_fs_violations(dir));
        }
        let test_dir = dir.join("tests");
        if test_dir.is_dir() {
            no_app_entry_path(&test_dir, &mut violations);
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

const WEFTON_WINLIFT_TARGETS: [&str; 6] = [
    "winlift_pipe",
    "winlift_retained",
    "winlift_deferred",
    "winlift_git",
    "winlift_acl",
    "winlift_plan",
];

fn allowed_test_targets(crate_name: &str, dir: &Path, entry: &Path) -> Vec<(String, PathBuf)> {
    let mut allowed = vec![("it".to_string(), entry.to_path_buf())];
    if crate_name == "wefton" {
        for name in WEFTON_WINLIFT_TARGETS {
            allowed.push((
                name.to_string(),
                dir.join("tests").join(format!("{}.rs", name)),
            ));
        }
    }
    allowed
}

fn targets_ok(crate_name: &str, dir: &Path, entry: &Path, targets: &[(String, PathBuf)]) -> bool {
    if targets.is_empty() {
        return true;
    }
    let allowed = allowed_test_targets(crate_name, dir, entry);
    let mut names = HashSet::new();
    let mut paths = HashSet::new();
    let mut has_entry = false;
    for target in targets {
        if !names.insert(&target.0) || !paths.insert(&target.1) {
            return false;
        }
        if !allowed.contains(target) {
            return false;
        }
        if target.0 == "it" && target.1.as_path() == entry {
            has_entry = true;
        }
    }
    has_entry
}

fn winlift_fs_violations(dir: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    let tests = dir.join("tests");
    let Ok(entries) = fs::read_dir(&tests) else {
        return violations;
    };
    let mut slots: Vec<(&str, String)> = vec![("it", "it".to_string())];
    for name in WEFTON_WINLIFT_TARGETS {
        slots.push((name, format!("{}.rs", name)));
    }
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_lowercase();
        for (slot, file) in &slots {
            if lower == file.to_lowercase() {
                if name.as_str() != file.as_str() {
                    violations.push(format!(
                        "{}: test file {} is a case-variant alias of {}",
                        tests.display(),
                        name,
                        slot
                    ));
                } else if entry
                    .file_type()
                    .map(|kind| kind.is_symlink())
                    .unwrap_or(false)
                {
                    violations.push(format!(
                        "{}: test file {} must be a real file, not a symlink",
                        tests.display(),
                        name
                    ));
                }
            }
        }
    }
    violations
}

fn no_app_entry_path(dir: &Path, violations: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            no_app_entry_path(&path, violations);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let source = fs::read_to_string(&path).unwrap();
            let includes_app_entry = source.split("#[").skip(1).any(|attribute| {
                let attr = attribute.split(']').next().unwrap();
                attr.split_once('=').is_some_and(|(name, value)| {
                    name.trim() == "path"
                        && matches!(
                            value.trim().trim_matches('"').rsplit('/').next(),
                            Some("app_entry.rs")
                        )
                })
            });
            if includes_app_entry {
                violations.push(format!(
                    "{}: app_entry.rs must be tested in the library",
                    path.display()
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WEFTON_WINLIFT_TARGETS, allowed_test_targets, targets_ok, winlift_fs_violations};
    use std::path::{Path, PathBuf};

    fn wefton_dir() -> PathBuf {
        PathBuf::from("/ws/crates/wefton")
    }

    fn wefton_entry(dir: &Path) -> PathBuf {
        dir.join("tests/it/main.rs")
    }

    #[test]
    fn allowed_winlift_targets_are_accepted() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let allowed = allowed_test_targets("wefton", &dir, &entry);
        assert_eq!(allowed.len(), 1 + WEFTON_WINLIFT_TARGETS.len());
        let mut targets = vec![("it".to_string(), entry.clone())];
        for name in WEFTON_WINLIFT_TARGETS {
            let path = dir.join("tests").join(format!("{}.rs", name));
            assert!(
                allowed.contains(&(name.to_string(), path.clone())),
                "allowlist must accept {}",
                name
            );
            targets.push((name.to_string(), path));
        }
        assert!(targets_ok("wefton", &dir, &entry, &targets));
    }

    #[test]
    fn duplicate_entry_path_is_rejected() {
        for crate_name in ["wefton", "foundation"] {
            let dir = PathBuf::from("/ws/crates").join(crate_name);
            let entry = dir.join("tests/it/main.rs");
            let targets = vec![
                ("it".to_string(), entry.clone()),
                ("duplicate_entry".to_string(), entry.clone()),
            ];
            assert!(
                !targets_ok(crate_name, &dir, &entry, &targets),
                "duplicate path must fail for {}",
                crate_name
            );
        }
    }

    #[test]
    fn duplicate_target_name_is_rejected() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let targets = vec![
            ("it".to_string(), entry.clone()),
            ("it".to_string(), dir.join("tests/other.rs")),
        ];
        assert!(!targets_ok("wefton", &dir, &entry, &targets));
    }

    #[test]
    fn missing_entry_is_rejected() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let targets = vec![(
            "winlift_pipe".to_string(),
            dir.join("tests/winlift_pipe.rs"),
        )];
        assert!(!targets_ok("wefton", &dir, &entry, &targets));
    }

    #[test]
    fn renamed_entry_alias_is_rejected() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let targets = vec![("renamed".to_string(), entry.clone())];
        assert!(!targets_ok("wefton", &dir, &entry, &targets));
    }

    #[test]
    fn winlift_name_on_foreign_file_is_rejected() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let targets = vec![
            ("it".to_string(), entry.clone()),
            ("winlift_pipe".to_string(), dir.join("tests/evil.rs")),
        ];
        assert!(!targets_ok("wefton", &dir, &entry, &targets));
    }

    #[test]
    fn foreign_name_on_winlift_file_is_rejected() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let targets = vec![
            ("it".to_string(), entry.clone()),
            ("evil".to_string(), dir.join("tests/winlift_pipe.rs")),
        ];
        assert!(!targets_ok("wefton", &dir, &entry, &targets));
    }

    #[test]
    fn non_listed_extra_target_still_fails() {
        let dir = wefton_dir();
        let entry = wefton_entry(&dir);
        let targets = vec![
            ("it".to_string(), entry.clone()),
            ("foo".to_string(), dir.join("tests/foo.rs")),
        ];
        assert!(!targets_ok("wefton", &dir, &entry, &targets));
        let other = PathBuf::from("/ws/crates/sessions");
        let other_entry = other.join("tests/it/main.rs");
        assert!(targets_ok(
            "sessions",
            &other,
            &other_entry,
            &[("it".to_string(), other_entry.clone())]
        ));
        assert!(!targets_ok(
            "sessions",
            &other,
            &other_entry,
            &[
                ("it".to_string(), other_entry.clone()),
                ("foo".to_string(), other.join("tests/foo.rs")),
            ]
        ));
    }

    fn scratch_wefton() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("wefton");
        std::fs::create_dir_all(dir.join("tests/it")).unwrap();
        std::fs::write(dir.join("tests/it/main.rs"), "").unwrap();
        (root, dir)
    }

    #[test]
    #[cfg(unix)]
    fn symlinked_winlift_file_is_rejected() {
        let (_root, dir) = scratch_wefton();
        let tests = dir.join("tests");
        std::fs::write(tests.join("real.rs"), "").unwrap();
        std::os::unix::fs::symlink(tests.join("real.rs"), tests.join("winlift_pipe.rs")).unwrap();
        let hits = winlift_fs_violations(&dir);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("winlift_pipe.rs"));
    }

    #[test]
    #[cfg(unix)]
    fn symlinked_it_dir_is_rejected() {
        let holder = tempfile::tempdir().unwrap();
        let real_it = holder.path().join("real_it");
        std::fs::create_dir_all(&real_it).unwrap();
        let (_root, dir) = scratch_wefton();
        std::fs::remove_dir_all(dir.join("tests/it")).unwrap();
        std::os::unix::fs::symlink(&real_it, dir.join("tests/it")).unwrap();
        let hits = winlift_fs_violations(&dir);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("test file it must be a real file"));
    }

    #[test]
    fn case_variant_winlift_file_is_rejected() {
        let (_root, dir) = scratch_wefton();
        std::fs::write(dir.join("tests/WINLIFT_PIPE.rs"), "").unwrap();
        let hits = winlift_fs_violations(&dir);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("WINLIFT_PIPE.rs"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn unrelated_case_distinct_fixtures_are_allowed() {
        let (_root, dir) = scratch_wefton();
        std::fs::write(dir.join("tests/README.fixture"), "").unwrap();
        std::fs::write(dir.join("tests/readme.fixture"), "").unwrap();
        assert!(winlift_fs_violations(&dir).is_empty());
    }

    #[test]
    fn real_winlift_layout_passes_fs_check() {
        let (_root, dir) = scratch_wefton();
        std::fs::write(dir.join("tests/winlift_pipe.rs"), "").unwrap();
        assert!(winlift_fs_violations(&dir).is_empty());
    }
}

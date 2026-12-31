use std::{
    fs,
    process::{Command, Output},
};

struct Workspace(wefton_testkit::TempDir);

impl Workspace {
    fn new() -> Self {
        let root = wefton_testkit::TempDir::new("wefton-license-cli");
        fs::create_dir_all(root.join("crates/probe/src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/probe\"]\nresolver = \"3\"\n\
             [workspace.package]\nlicense = \"Apache-2.0\"\n",
        )
        .unwrap();
        fs::write(root.join("crates/probe/src/lib.rs"), "").unwrap();
        fs::write(
            root.join("LICENSE"),
            "Apache License\nVersion 2.0, January 2004\n",
        )
        .unwrap();
        Self(root)
    }

    fn manifest(&self, fields: &str) {
        fs::write(
            self.0.join("crates/probe/Cargo.toml"),
            format!("[package]\nname = \"license-probe\"\nversion = \"0.1.0\"\n{fields}\n"),
        )
        .unwrap();
    }

    fn check(&self) -> (Output, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["check-license", "--root"])
            .arg(self.0.as_os_str())
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout.clone()).unwrap();
        (output, text)
    }
}

#[test]
fn license_inheritance_must_be_in_package() {
    let root = Workspace::new();
    for fields in [
        "[package.metadata.license_probe]\nlicense.workspace = true",
        "[package.metadata]\nlicense.workspace = true",
        "[package.metadata]\ndescription = '''\nlicense.workspace = true\n'''",
        "license = \"MIT\"",
        "",
    ] {
        root.manifest(fields);
        let (output, text) = root.check();
        assert_eq!(output.status.code(), Some(1), "{fields}\n{text}");
        assert!(
            text.replace('\\', "/").contains(
                "FAIL check-license crates/probe/Cargo.toml lacks `license.workspace = true`"
            ),
            "{fields}\n{text}"
        );
        assert!(text.contains("NOTICE scan: 1 packages"), "{text}");
        assert!(text.contains("check-license: FAIL 1 problems"), "{text}");
    }
}

#[test]
fn invalid_license_inheritance_is_rejected() {
    let root = Workspace::new();
    for fields in ["license.workspace = false", "license.workspace = \"true\""] {
        root.manifest(fields);
        let (output, text) = root.check();
        assert_eq!(output.status.code(), Some(1), "{fields}\n{text}");
        assert!(
            text.replace('\\', "/").contains(
                "FAIL check-license crates/probe/Cargo.toml lacks `license.workspace = true`"
            ),
            "{fields}\n{text}"
        );
    }
}

#[test]
fn license_inheritance_accepts_toml_package_forms() {
    let root = Workspace::new();
    for fields in [
        "license.workspace = true",
        "  license . workspace = true # inherit the workspace license",
        "license = { workspace = true }",
        "[package.license]\nworkspace = true",
    ] {
        root.manifest(fields);
        let (output, text) = root.check();
        assert!(output.status.success(), "{fields}\n{text}");
        assert!(text.contains("check-license: PASS"), "{text}");
    }
}

#[test]
#[cfg(unix)]
fn unreadable_package_dir_fails_check_license() {
    use std::os::unix::fs::PermissionsExt;
    let root = Workspace::new();
    root.manifest("license.workspace = true");
    let dir = root.0.join("crates/probe");
    for name in ["NOTICE", "NOTICE.txt", "NOTICE.md"] {
        fs::write(dir.join(name), "attribution").unwrap();
    }

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
    struct Restore<'a>(&'a std::path::Path);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            fs::set_permissions(self.0, fs::Permissions::from_mode(0o755)).ok();
        }
    }
    let _restore = Restore(dir.as_path());
    let (output, text) = root.check();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("FAIL check-license"), "{text}");
    assert!(
        text.replace('\\', "/")
            .contains(&dir.to_string_lossy().replace('\\', "/")),
        "failure must name the unreadable package dir, got:\n{text}"
    );
}

#[test]
fn every_supported_notice_is_listed() {
    let root = Workspace::new();
    root.manifest("license.workspace = true");
    let dir = root.0.join("crates/probe");

    for names in [
        vec![],
        vec!["NOTICE"],
        vec!["NOTICE", "NOTICE.txt"],
        vec!["NOTICE", "NOTICE.txt", "NOTICE.md"],
        vec!["NOTICE", "NOTICE.txt", "NOTICE.md", "NOTICE-foo"],
    ] {
        for name in &names {
            fs::write(dir.join(name), "attribution").unwrap();
        }
        let (output, text) = root.check();
        assert!(output.status.success(), "{text}");
        let lines: Vec<_> = text
            .lines()
            .filter(|line| line.starts_with("NOTICE check-license"))
            .collect();
        let mut expected: Vec<_> = names
            .iter()
            .map(|name| {
                format!(
                    "NOTICE check-license license-probe 0.1.0: {}",
                    dir.join(name).display().to_string().replace('\\', "/")
                )
            })
            .collect();
        expected.sort();
        assert_eq!(lines, expected, "{text}");
        assert!(
            text.contains(&format!(
                "NOTICE scan: 1 packages, {} NOTICE files",
                names.len()
            )),
            "{text}"
        );
    }
}

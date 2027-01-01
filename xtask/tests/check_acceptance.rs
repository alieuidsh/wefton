use std::{
    fs,
    process::{Command, Output},
};

struct Tree(wefton_testkit::TempDir);

impl Tree {
    fn new() -> Self {
        let root = wefton_testkit::TempDir::new("wefton-acceptance-cli");
        fs::create_dir_all(root.join("crates/demo/tests")).unwrap();
        Self(root)
    }

    fn fixture(&self, name: &str, content: &str) {
        fs::write(self.0.join("crates/demo/tests").join(name), content).unwrap();
    }

    fn run(&self) -> (Output, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["check-acceptance", "--root"])
            .arg(self.0.as_os_str())
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout.clone()).unwrap();
        (output, text.replace('\\', "/"))
    }

    fn finding(&self, name: &str, line: usize) -> String {
        format!("crates/demo/tests/{name}:{line}:")
    }
}

#[test]
fn tagged_harness_only_passes() {
    let tree = Tree::new();
    tree.fixture(
        "a_harness_only.rs",
        "//! ACCEPTANCE: DEMO\nmod harness;\nfn t() { let _ = harness::Prod::new(); }\n",
    );
    let (output, text) = tree.run();
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("check-acceptance: 1 tagged files, 0 findings"),
        "{text}"
    );
}

#[test]
fn tagged_fake_store_fails_with_file_and_line() {
    let tree = Tree::new();
    tree.fixture(
        "b_fake_store.rs",
        "//! ACCEPTANCE: DEMO\nstruct FakeStore;\n",
    );
    let (output, text) = tree.run();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains(&tree.finding("b_fake_store.rs", 2)), "{text}");
    assert!(
        text.contains("check-acceptance: 1 tagged files, 1 findings"),
        "{text}"
    );
}

#[test]
fn fake_store_in_comment_and_string_passes() {
    let tree = Tree::new();
    tree.fixture(
        "c_comment_string.rs",
        "//! ACCEPTANCE: DEMO\n// FakeStore in a comment\nconst S: &str = \"FakeStore in a string\";\n",
    );
    let (output, text) = tree.run();
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("check-acceptance: 1 tagged files, 0 findings"),
        "{text}"
    );
}

#[test]
fn untagged_fake_store_passes() {
    let tree = Tree::new();
    tree.fixture("d_untagged.rs", "struct FakeStore;\n");
    let (output, text) = tree.run();
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("check-acceptance: 0 tagged files, 0 findings"),
        "{text}"
    );
}

#[test]
fn tagged_common_use_fails_with_file_and_line() {
    let tree = Tree::new();
    tree.fixture(
        "e_common_use.rs",
        "//! ACCEPTANCE: DEMO\nuse common::fakes;\nfn t() {}\n",
    );
    let (output, text) = tree.run();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains(&tree.finding("e_common_use.rs", 2)), "{text}");
    assert!(
        text.contains("check-acceptance: 1 tagged files, 1 findings"),
        "{text}"
    );
}

#[test]
fn in_memory_identifiers_fail_with_file_and_line() {
    let tree = Tree::new();
    tree.fixture(
        "f_in_memory.rs",
        "//! ACCEPTANCE: DEMO\nfn in_memory_store() {}\n",
    );
    let (output, text) = tree.run();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains(&tree.finding("f_in_memory.rs", 2)), "{text}");
    assert!(
        text.contains("check-acceptance: 1 tagged files, 1 findings"),
        "{text}"
    );
}

#[test]
fn missing_root_fails_closed() {
    let tree = Tree::new();
    let missing = tree.0.join("no-such-root");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["check-acceptance", "--root"])
        .arg(&missing)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout.clone())
        .unwrap()
        .replace('\\', "/");
    assert_eq!(output.status.code(), Some(1), "{text}");
    let needle = missing.to_string_lossy().replace('\\', "/");
    assert!(text.contains(&needle), "{text}");
    assert!(
        text.contains("check-acceptance: 0 tagged files, 1 findings"),
        "{text}"
    );
}

#[test]
fn unreadable_subdirectory_fails_closed() {
    let tree = Tree::new();
    tree.fixture("g_ok.rs", "//! ACCEPTANCE: DEMO\nfn t() {}\n");
    let sub = tree.0.join("crates/demo/tests/sub");
    fs::create_dir(&sub).unwrap();
    let denied = Command::new("chmod")
        .args(["000"])
        .arg(&sub)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
        && fs::read_dir(&sub).is_err();
    if !denied {
        let _ = Command::new("chmod").args(["755"]).arg(&sub).output();
        eprintln!("SKIP: chmod did not prevent directory access");
        return;
    }
    let (output, text) = tree.run();
    let _ = Command::new("chmod").args(["755"]).arg(&sub).output();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("sub"), "{text}");
    assert!(
        text.contains("check-acceptance: 1 tagged files, 1 findings"),
        "{text}"
    );
}

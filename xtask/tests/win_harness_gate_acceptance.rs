//! ACCEPTANCE:
use std::process::{Command, Output};

const HARNESS: &str = "#[cfg(target_os = \"linux\")]\npub struct FutureLinuxOnly;\n#[cfg(target_os = \"linux\")]\npub struct Prod;\npub struct PlainHelper;\n";

struct Tree {
    root: wefton_testkit::TempDir,
}

impl Tree {
    fn new() -> Self {
        let root = wefton_testkit::TempDir::new("wefton win harness cli 門控");
        println!("fixture root: {}", root.display());
        std::fs::create_dir_all(root.join("crates/wefton/tests/harness")).unwrap();
        std::fs::create_dir_all(root.join("xtask")).unwrap();
        let seed = include_str!("fixtures/arch/seed-map.json");
        std::fs::write(root.join("map.json"), seed).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/wefton\", \"xtask\"]\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Cargo.lock"),
            "version = 3\n\n[[package]]\nname = \"wefton\"\nversion = \"0.0.0\"\n\n[[package]]\nname = \"xtask\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("NOTICE"),
            "wefton\nCopyright 2026 the wefton authors\n\nThird-party components shipped in the release bundle\n\nDevelopment tools (not shipped)\n\ncargo-nextest 0.9.151 (Apache-2.0 OR MIT)\n",
        )
        .unwrap();
        for (dir, name) in [("crates/wefton", "wefton"), ("xtask", "xtask")] {
            let features = if name == "wefton" {
                "\n[features]\npdf = []\n"
            } else {
                ""
            };
            std::fs::write(
                root.join(dir).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\n{features}"),
            )
            .unwrap();
            std::fs::create_dir_all(root.join(dir).join("src")).unwrap();
            std::fs::write(root.join(dir).join("src/main.rs"), "fn main() {}\n").unwrap();
        }
        std::fs::write(root.join("crates/wefton/tests/harness/mod.rs"), HARNESS).unwrap();
        Self { root }
    }

    fn fixture(&self, name: &str, content: &str) {
        std::fs::write(self.root.join("crates/wefton/tests").join(name), content).unwrap();
    }

    fn run(&self) -> (Output, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["check-src", "--root"])
            .arg(self.root.as_os_str())
            .args(["--map"])
            .arg(self.root.join("map.json"))
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout.clone())
            .unwrap()
            .replace('\\', "/");
        (output, text)
    }
}

#[test]
fn win_harness_gate_cli_diagnostic() {
    let tree = Tree::new();
    tree.fixture(
        "win_gate_demo.rs",
        "mod harness;\nfn uses_future() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    let (output, text) = tree.run();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("win_gate_demo.rs:3"), "{text}");
    assert!(text.contains("FutureLinuxOnly"), "{text}");
    tree.fixture(
        "win_gate_demo.rs",
        "#![cfg(target_os = \"linux\")]\nmod harness;\nfn uses_future() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    let (output, text) = tree.run();
    assert!(output.status.success(), "{text}");
    assert_eq!(output.status.code(), Some(0), "{text}");
}

#[test]
fn win_harness_gate_reports_unreadable_input_bilingual() {
    let tree = Tree::new();

    for broken_harness in [false, true] {
        let name = "gate_io.rs";
        let path = if broken_harness {
            tree.fixture(
                name,
                "mod harness; fn broken() { let _ = harness::FutureLinuxOnly; }\n",
            );
            tree.root.join("crates/wefton/tests/harness/mod.rs")
        } else {
            tree.root.join("crates/wefton/tests").join(name)
        };
        std::fs::write(path, b"\xff\xfe invalid\n").unwrap();
        let (output, text) = tree.run();
        assert_eq!(output.status.code(), Some(1), "{text}");
        assert!(text.contains("gate_io.rs:1 IO "), "{text}");
        assert!(
            text.contains("stream did not contain valid UTF-8"),
            "{text}"
        );
        assert!(text.contains("無法讀取輸入"), "{text}");
    }
}

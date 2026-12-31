const HARNESS: &str = "#[cfg(target_os = \"linux\")]\npub struct FutureLinuxOnly;\n#[cfg(target_os = \"linux\")]\npub struct Prod;\npub struct PlainHelper;\n";

struct GateRoot {
    path: wefton_testkit::TempDir,
}

impl GateRoot {
    fn new() -> Self {
        let path = wefton_testkit::TempDir::new("wefton win harness gate 門控");
        println!("fixture root: {}", path.display());
        std::fs::create_dir_all(path.join("crates/wefton/tests/harness")).unwrap();
        std::fs::create_dir_all(path.join("xtask")).unwrap();
        let seed = include_str!("../../tests/fixtures/arch/seed-map.json");
        std::fs::write(path.join("map.json"), seed).unwrap();
        std::fs::write(
            path.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/wefton\", \"xtask\"]\n",
        )
        .unwrap();
        std::fs::write(
            path.join("Cargo.lock"),
            "version = 3\n\n[[package]]\nname = \"wefton\"\nversion = \"0.0.0\"\n\n[[package]]\nname = \"xtask\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        std::fs::write(
            path.join("NOTICE"),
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
                path.join(dir).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\n{features}"),
            )
            .unwrap();
            std::fs::create_dir_all(path.join(dir).join("src")).unwrap();
            std::fs::write(path.join(dir).join("src/main.rs"), "fn main() {}\n").unwrap();
        }
        std::fs::write(path.join("crates/wefton/tests/harness/mod.rs"), HARNESS).unwrap();
        Self { path }
    }

    fn test(&self, name: &str, content: &str) {
        std::fs::write(self.path.join("crates/wefton/tests").join(name), content).unwrap();
    }

    fn args(&self) -> Vec<String> {
        vec![
            "--root".to_string(),
            self.path.to_string_lossy().into_owned(),
            "--map".to_string(),
            self.path.join("map.json").to_string_lossy().into_owned(),
        ]
    }
}

#[test]
fn win_harness_gate_refuses_ungated_use() {
    let root = GateRoot::new();
    root.test(
        "gate_refuses.rs",
        "mod harness;\nfn uses_future() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    let args = root.args();
    assert_eq!(super::run_src(&args), 1);
}

#[test]
fn win_harness_gate_accepts_crate_gate() {
    let root = GateRoot::new();
    let name = "gate_crate.rs";
    root.test(
        name,
        "mod harness;\nfn uses_future() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    let args = root.args();
    assert_eq!(super::run_src(&args), 1);
    root.test(
        name,
        "#![cfg(target_os = \"linux\")]\nmod harness;\n// harness::FutureLinuxOnly in a comment\nconst S: &str = \"harness::FutureLinuxOnly\";\nfn uses_future() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 0);
}

#[test]
fn win_harness_gate_accepts_each_use_gate() {
    let root = GateRoot::new();
    let name = "gate_uses.rs";
    root.test(
        name,
        "mod harness;\nuse harness::FutureLinuxOnly;\nfn via_import() {\n    let _ = FutureLinuxOnly;\n}\nfn qualified() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    let args = root.args();
    assert_eq!(super::run_src(&args), 1);
    root.test(
        name,
        "mod harness;\n#[cfg(target_os = \"linux\")]\nuse harness::FutureLinuxOnly;\n#[cfg(target_os = \"linux\")]\nfn via_import() {\n    let _ = FutureLinuxOnly;\n}\n#[cfg(target_os = \"linux\")]\nfn qualified() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 0);
    root.test(
        name,
        "mod harness;\n#[cfg(target_os = \"linux\")]\nuse harness::FutureLinuxOnly;\n#[cfg(target_os = \"linux\")]\nfn via_import() {\n    let _ = FutureLinuxOnly;\n}\n#[cfg(target_os = \"linux\")]\nfn qualified() {\n    let _ = harness::FutureLinuxOnly;\n}\nfn sibling() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 1);
    root.test(
        name,
        "mod harness;\n#[cfg(target_os = \"linux\")]\nfn gated() { let _ = harness::FutureLinuxOnly; } fn sibling() { let _ = harness::FutureLinuxOnly; }\n",
    );
    assert_eq!(super::run_src(&args), 1);
    root.test(
        name,
        "mod harness;\n#[cfg(target_os = \"linux\")]\nuse harness::FutureLinuxOnly;\n#[cfg(target_os = \"linux\")]\nfn qualified() {\n    let _ = harness::FutureLinuxOnly;\n}\nfn bare() {\n    let _ = FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 1);
}

#[test]
fn win_harness_gate_reports_struct_literal_import() {
    let root = GateRoot::new();
    let name = "gate_struct.rs";

    root.test(
        name,
        "mod harness;\n#[cfg(target_os = \"linux\")]\nuse harness::FutureLinuxOnly;\nfn build() {\n    let _ = FutureLinuxOnly { x: 1 };\n}\nfn make() {\n    let _ = FutureLinuxOnly::make();\n}\n",
    );
    let args = root.args();
    assert_eq!(super::run_src(&args), 1);
    root.test(
        name,
        "mod harness;\n#[cfg(target_os = \"linux\")]\nuse harness::FutureLinuxOnly;\n#[cfg(target_os = \"linux\")]\nfn build() {\n    let _ = FutureLinuxOnly { x: 1 };\n}\n#[cfg(target_os = \"linux\")]\nfn make() {\n    let _ = FutureLinuxOnly::make();\n}\n",
    );
    assert_eq!(super::run_src(&args), 0);
}

#[test]
fn win_harness_gate_reports_module_alias() {
    let root = GateRoot::new();
    let name = "gate_alias.rs";

    root.test(
        name,
        "mod harness;\nuse crate::harness as h;\nfn uses_future() {\n    let _ = h::FutureLinuxOnly;\n}\n",
    );
    let args = root.args();
    assert_eq!(super::run_src(&args), 1);
    root.test(
        name,
        "#![cfg(target_os = \"linux\")]\nmod harness;\nuse crate::harness as h;\nfn uses_future() {\n    let _ = h::FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 0);

    root.test(
        name,
        "mod harness;\nuse harness as h;\nuse h::FutureLinuxOnly;\nfn uses_future() {\n    let _ = FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 1);
}

#[test]
fn win_harness_gate_reports_grouped_module_alias() {
    let root = GateRoot::new();
    let args = root.args();

    for (import, alias) in [
        ("use crate::{harness as h};", "h"),
        ("use self::{harness as h};", "h"),
        ("use super::{harness as h};", "h"),
        ("use {crate::{harness as h}};", "h"),
        ("use crate::{harness::{self as h}};", "h"),
        ("use harness::{self as h, PlainHelper};", "h"),
        (
            "use crate::{harness::{self as h, PlainHelper as Plain}};",
            "h",
        ),
        ("use {h2 as h}; use crate::{harness as h2};", "h"),
        ("use crate::{harness as r#h};", "h"),
        ("use crate::{harness as 工具};", "工具"),
        ("use harness as há;", "há"),
    ] {
        println!("grouped alias: {import}");
        let source = format!(
            "mod harness;\n{import}\nfn uses_future() {{ let _ = {alias}::FutureLinuxOnly; }}\n"
        );
        root.test("gate_grouped_alias.rs", &source);
        assert_eq!(super::run_src(&args), 1, "{import}");
        root.test(
            "gate_grouped_alias.rs",
            &format!("#![cfg(target_os = \"linux\")]\n{source}"),
        );
        assert_eq!(super::run_src(&args), 0, "{import}");
        root.test(
            "gate_grouped_alias.rs",
            &format!("mod harness;\n{import}\n#[cfg(target_os = \"linux\")]\nfn uses_future() {{ let _ = {alias}::FutureLinuxOnly; }}\n"),
        );
        assert_eq!(super::run_src(&args), 0, "{import}");
    }

    for import in [
        "use crate::{harness::{FutureLinuxOnly as F}};",
        "use self::{harness::{FutureLinuxOnly as F}};",
        "use harness::{FutureLinuxOnly as F, PlainHelper as Other};",
        "use crate::{harness as h}; #[cfg(target_os = \"linux\")] use h::{FutureLinuxOnly as F};",
        "use crate::{harness::{*}};",
    ] {
        let binding = if import.contains('*') {
            "FutureLinuxOnly"
        } else {
            "F"
        };
        let source = format!(
            "mod harness;\n#[cfg(target_os = \"linux\")]\n{import}\nfn uses_future() {{ let _ = {binding} {{}}; }}\n"
        );
        root.test("gate_grouped_alias.rs", &source);
        assert_eq!(super::run_src(&args), 1, "{import}");
        root.test(
            "gate_grouped_alias.rs",
            &format!("#![cfg(target_os = \"linux\")]\n{source}"),
        );
        assert_eq!(super::run_src(&args), 0, "{import}");
    }
    root.test(
        "gate_grouped_alias.rs",
        "mod harness;\n// use crate::{harness as h};\nconst S: &str = \"use crate::{harness as h};\";\nuse crate::{harness as actual, unrelated as h};\nfn plain() { let _ = actual::PlainHelper; let _ = h::FutureLinuxOnly; }\n",
    );
    assert_eq!(super::run_src(&args), 0);
}

#[test]
fn win_harness_gate_reports_unreadable_input() {
    let root = GateRoot::new();
    std::fs::write(
        root.path.join("crates/wefton/tests/gate_broken.rs"),
        b"mod harness;\nfn broken() {\n    let _ = harness::FutureLinuxOnly;\n}\n\xff\xfe invalid\n",
    )
    .unwrap();
    let args = root.args();
    assert_eq!(super::run_src(&args), 1);
    std::fs::remove_file(root.path.join("crates/wefton/tests/gate_broken.rs")).unwrap();
    std::fs::create_dir_all(root.path.join("crates/wefton/tests/broken")).unwrap();
    std::fs::write(
        root.path.join("crates/wefton/tests/broken/mod.rs"),
        b"#[cfg(target_os = \"linux\")]\npub struct FutureLinuxOnly;\n\xff\n",
    )
    .unwrap();
    root.test(
        "gate_broken_harness.rs",
        "#[path = \"broken/mod.rs\"]\nmod harness;\nfn uses_future() {\n    let _ = harness::FutureLinuxOnly;\n}\n",
    );
    assert_eq!(super::run_src(&args), 1);
}

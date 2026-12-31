//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use harness::ext::run_command_timeout;

struct AccRoot(tempfile::TempDir);

impl AccRoot {
    fn new(label: &str) -> Self {
        Self(
            tempfile::Builder::new()
                .prefix(&format!("check todo {label}-"))
                .tempdir()
                .unwrap(),
        )
    }

    fn put(&self, rel: &str, text: &str) {
        let p = self.0.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn seed(&self) {
        self.put("crates/alpha/Cargo.toml", "[package]\nname = \"alpha\"\n");
        self.put(
            "crates/alpha/src/lib.rs",
            "pub fn f() {\n    todo!(\"ship\");\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        todo!(\"excluded\");\n    }\n}\n",
        );
    }
}

fn acc_xtask() -> Option<std::path::PathBuf> {
    let mut dir = std::env::current_exe().ok()?;
    dir.pop();
    if dir.file_name().and_then(|n| n.to_str()) == Some("deps") {
        dir.pop();
    } else {
        return None;
    }
    let bin = dir.join("xtask");
    std::fs::metadata(&bin).ok().map(|_| bin)
}

fn acc_run(bin: &std::path::Path, root: &AccRoot, baseline: &str) -> std::process::Output {
    let base = root.0.path().join("base.json");
    std::fs::write(&base, baseline).unwrap();
    let mut command = wefton_testkit::command_from(bin);
    command
        .arg("check-todo")
        .arg("--root")
        .arg(root.0.path())
        .arg("--baseline")
        .arg(&base);
    run_command_timeout(&mut command, std::time::Duration::from_secs(120))
        .unwrap_or_else(|e| panic!("xtask check-todo did not finish: {e}"))
}

#[test]
fn check_todo_acceptance_at_baseline_passes() {
    let Some(bin) = acc_xtask() else {
        eprintln!(
            "SKIP check_todo_acceptance: xtask binary not built; run cargo build -p xtask first"
        );
        return;
    };
    let root = AccRoot::new("pass");
    root.seed();
    let out = acc_run(&bin, &root, "{\"alpha\": 1}\n");
    assert!(out.status.success(), "exit 0 at baseline: {out:?}");
}

#[test]
fn check_todo_acceptance_above_baseline_fails() {
    let Some(bin) = acc_xtask() else {
        eprintln!(
            "SKIP check_todo_acceptance: xtask binary not built; run cargo build -p xtask first"
        );
        return;
    };
    let root = AccRoot::new("fail");
    root.seed();
    let out = acc_run(&bin, &root, "{\"alpha\": 0}\n");
    assert_eq!(out.status.code(), Some(1), "exit 1 above baseline: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("FAIL check-todo alpha above baseline 0 -> 1"),
        "names crate, baseline, now: {stdout}"
    );
    assert!(
        stdout.contains("crates/alpha/src/lib.rs:2"),
        "names file:line: {stdout}"
    );
}

//! A repository brings no settings with it: nothing in the current folder or above it is
//! used as wefton's data folder or sandbox file unless the person names it.

use std::path::Path;

fn run(root: &Path, cwd: &Path, args: &[&str]) -> (serde_json::Value, String) {
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(cwd)
        .args(args)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("share"));
    for name in ["WEFTON_DATA_DIR", "WEFTON_PROJECT_ID", "WEFTON_ACTOR"] {
        command.env_remove(name);
    }
    let out = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{stderr}");
    (serde_json::from_slice(&out.stdout).unwrap(), stderr)
}

#[test]
fn a_cloned_repository_does_not_choose_the_data_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("cloned");
    let brought = repo.join(".wefton-data");
    let deep = repo.join("a/b");
    std::fs::create_dir_all(&brought).unwrap();
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(repo.join("sandbox.json"), r#"{"kind":"none"}"#).unwrap();
    let normal = root.join("share/wefton");
    let shown = brought.to_str().unwrap();
    for cwd in [&repo, &deep] {
        let (record, note) = run(&root, cwd, &["context", "show"]);
        assert_eq!(record["data_dir"], normal.to_str().unwrap(), "{record}");
        assert_eq!(record["data_source"], "default");
        assert_eq!(record["ignored_data_folder"], shown, "{record}");
        let lines: Vec<&str> = note.lines().filter(|line| line.contains(shown)).collect();
        assert_eq!(lines.len(), 1, "{note}");
        assert!(lines[0].contains(&format!("--data-dir {shown}")), "{note}");
    }
    // Named on purpose, it is used, and nothing is said about it.
    let (record, note) = run(&root, &repo, &["context", "show", "--data-dir", shown]);
    assert_eq!(record["data_dir"], shown);
    assert_eq!(record["data_source"], "flag");
    assert!(record.get("ignored_data_folder").is_none(), "{record}");
    assert!(!note.contains("--data-dir"), "{note}");
}

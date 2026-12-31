#[test]
fn context_uses_platform_default() {
    let temp = tempfile::tempdir().unwrap();
    let output = crate::harness::ext::wefton_command()
        .current_dir(temp.path())
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", temp.path())
        .env("USERPROFILE", temp.path())
        .env("LOCALAPPDATA", temp.path())
        .env("XDG_CONFIG_HOME", temp.path().join("config"))
        .env("XDG_DATA_HOME", temp.path().join("data"))
        .args(["context", "show", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = if cfg!(windows) {
        temp.path().join("wefton").join("data")
    } else {
        temp.path().join("data").join("wefton")
    };
    assert_eq!(
        std::path::PathBuf::from(json["data_dir"].as_str().unwrap()),
        expected
    );
    assert_eq!(json["data_source"], "default");
    assert!(!temp.path().join(".wefton").exists());
}

fn command(
    data: &std::path::Path,
    cwd: &std::path::Path,
    args: &[&str],
) -> (bool, serde_json::Value) {
    let output = crate::harness::ext::wefton_command()
        .current_dir(cwd)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", cwd)
        .env("WEFTON_DATA_DIR", data)
        .args(args)
        .output()
        .unwrap();
    let json = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), json)
}

#[test]
fn add_list_remove_preserves_root_and_stores_globs() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let root = temp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("note"), b"unchanged\0content").unwrap();
    let (ok, item) = command(
        &data,
        temp.path(),
        &[
            "library",
            "add",
            "--root",
            "root",
            "--id",
            "my-lib",
            "--include",
            "*.md",
            "--include",
            "*.txt",
            "--exclude",
            "secret/**",
        ],
    );
    assert!(ok, "{item}");
    assert_eq!(item["root"], root.to_str().unwrap());
    assert_eq!(item["scope"], "global");
    assert_eq!(item["status"], "registered");
    assert!(item["created_at"].is_string());
    assert_eq!(item["include"], serde_json::json!(["*.md", "*.txt"]));
    assert_eq!(item["exclude"], serde_json::json!(["secret/**"]));
    assert!(data.join("wefton.db").is_file());
    assert!(data.join("libraries/my-lib").is_dir());
    let (ok, listing) = command(&data, temp.path(), &["library", "list"]);
    assert!(ok);
    assert_eq!(listing["libraries"], serde_json::json!([item]));
    let (ok, removed) = command(&data, temp.path(), &["library", "remove", "my-lib"]);
    assert!(ok);
    assert_eq!(removed, serde_json::json!({"removed":"my-lib"}));
    assert!(!data.join("libraries/my-lib").exists());
    assert_eq!(
        std::fs::read(root.join("note")).unwrap(),
        b"unchanged\0content"
    );
    let (ok, listing) = command(&data, temp.path(), &["library", "list"]);
    assert!(ok);
    assert_eq!(listing["libraries"], serde_json::json!([]));
}

#[test]
fn invalid_roots_write_nothing() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    std::fs::write(t.path().join("file"), "x").unwrap();
    for name in ["missing", "file"] {
        let (ok, error) = command(&data, t.path(), &["library", "add", "--root", name]);
        assert!(!ok);
        assert_eq!(error["error"]["code"], "InvalidArgument");
        assert!(!data.exists());
    }
}

#[test]
fn invalid_id_conflicts_unknown_scope_and_missing_remove() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    for name in ["one", "two"] {
        std::fs::create_dir(t.path().join(name)).unwrap();
    }
    for id in [
        "BAD",
        "-bad",
        "bad_thing",
        "",
        "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklm",
    ] {
        let (ok, e) = command(
            &data,
            t.path(),
            &["library", "add", "--root", "one", "--id", id],
        );
        assert!(!ok, "{id}");
        assert_eq!(e["error"]["code"], "InvalidArgument");
    }
    let (ok, e) = command(
        &data,
        t.path(),
        &[
            "library",
            "add",
            "--root",
            "one",
            "--scope",
            "project:missing",
        ],
    );
    assert!(!ok);
    assert_eq!(e["error"]["code"], "NotFound");
    let (ok, _) = command(
        &data,
        t.path(),
        &["library", "add", "--root", "one", "--id", "first"],
    );
    assert!(ok);
    let (ok, e) = command(
        &data,
        t.path(),
        &["library", "add", "--root", "one", "--id", "other"],
    );
    assert!(!ok);
    assert_eq!(e["error"]["code"], "Conflict");
    assert!(e["error"]["message"].as_str().unwrap().contains("first"));
    let (ok, e) = command(
        &data,
        t.path(),
        &["library", "add", "--root", "two", "--id", "first"],
    );
    assert!(!ok);
    assert_eq!(e["error"]["code"], "Conflict");
    let (ok, e) = command(&data, t.path(), &["library", "remove", "unknown"]);
    assert!(!ok);
    assert_eq!(e["error"]["code"], "NotFound");
}

#[test]
fn unicode_root_gets_ascii_hashed_id() {
    use sha2::{Digest, Sha256};
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let root = t.path().join("研究筆記");
    std::fs::create_dir(&root).unwrap();
    let (ok, item) = command(
        &data,
        t.path(),
        &["library", "add", "--root", root.to_str().unwrap()],
    );
    assert!(ok, "{item}");
    let digest = Sha256::digest(root.to_str().unwrap().as_bytes());
    let id = format!("lib-{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2]);
    assert_eq!(item["id"], id);
    assert!(data.join("libraries").join(id).is_dir());
}

#[test]
fn project_default_and_scope_filter_and_sorted_list() {
    use std::time::Duration;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let repo = t.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "project1".into(),
                fields: [(
                    "repo".into(),
                    JsonValue::String(repo.to_string_lossy().into_owned()),
                )]
                .into(),
            },
        )
        .unwrap();
    let root1 = t.path().join("root1");
    let root2 = t.path().join("root2");
    std::fs::create_dir(&root1).unwrap();
    std::fs::create_dir(&root2).unwrap();
    let (ok, item) = command(
        &data,
        &repo,
        &[
            "library",
            "add",
            "--root",
            root1.to_str().unwrap(),
            "--id",
            "z",
        ],
    );
    assert!(ok, "{item}");
    assert_eq!(item["scope"], "project:project1");
    let (ok, item) = command(
        &data,
        &repo,
        &[
            "library",
            "add",
            "--root",
            root2.to_str().unwrap(),
            "--id",
            "a",
            "--scope",
            "global",
        ],
    );
    assert!(ok, "{item}");
    let (ok, result) = command(&data, &repo, &["library", "list"]);
    assert!(ok);
    assert_eq!(result["libraries"][0]["id"], "a");
    assert_eq!(result["libraries"][1]["id"], "z");
    let (ok, result) = command(
        &data,
        &repo,
        &["library", "list", "--scope", "project:project1"],
    );
    assert!(ok);
    assert_eq!(result["libraries"].as_array().unwrap().len(), 1);
    assert_eq!(result["libraries"][0]["id"], "z");
}

#[test]
fn empty_globs_are_rejected() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    for flag in ["--include", "--exclude"] {
        let (ok, result) = command(
            &data,
            t.path(),
            &["library", "add", "--root", root.to_str().unwrap(), flag, ""],
        );
        assert!(!ok);
        assert_eq!(result["error"]["code"], "InvalidArgument");
        assert!(!data.exists());
    }
}

#[test]
fn index_overlap_is_refused_without_touching_root() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = root.join("data");
    std::fs::create_dir(&root).unwrap();
    let (ok, result) = command(
        &data,
        t.path(),
        &["library", "add", "--root", root.to_str().unwrap()],
    );
    assert!(!ok);
    assert_eq!(result["error"]["code"], "InvalidArgument");
    assert!(!data.exists());
}

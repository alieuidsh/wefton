use rusqlite::Connection;
use std::path::Path;

fn command(data: &Path, cwd: &Path, args: &[&str]) -> (bool, serde_json::Value) {
    let output = crate::harness::ext::wefton_command()
        .current_dir(cwd)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", cwd)
        .env("WEFTON_DATA_DIR", data)
        .args(args)
        .output()
        .unwrap();
    (
        output.status.success(),
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        }),
    )
}
fn rows(db: &Connection) -> Vec<(i64, String, i64, i64, String, String)> {
    db.prepare("SELECT id,heading_path,line_start,line_end,text,meta FROM chunks ORDER BY ord")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}
#[test]
fn library_default_extensions_ignore_case_but_explicit_globs_keep_case() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let run = |args: &[&str]| {
        let (ok, value) = command(&data, tmp.path(), args);
        assert!(ok, "{value}");
        value
    };
    for id in ["standard", "custom"] {
        let root = tmp.path().join(id);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("臺灣.Md"), "# 行程\n家庭團聚").unwrap();
        std::fs::write(root.join("kept.md"), "regular").unwrap();
        std::fs::write(root.join("omit.Md"), "excluded").unwrap();
        let mut add = vec![
            "library",
            "add",
            "--root",
            id,
            "--id",
            id,
            "--exclude",
            "omit.Md",
        ];
        if id == "custom" {
            add.extend(["--include", "*.md"]);
        }
        run(&add);
        let index = run(&["library", "index", id, "--no-embed"]);
        assert_eq!(index["files_scanned"], if id == "standard" { 2 } else { 1 });
        let answer = run(&["library", "find", "家庭團聚", "--library", id]);
        if id == "standard" {
            assert_eq!(answer["results"][0]["path"], "臺灣.Md", "{answer}");
        } else {
            assert_eq!(answer["results"], serde_json::json!([]), "{answer}");
        }
    }
}

#[test]
fn library_keeps_prose_between_rules_and_limits_yaml_to_markdown() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("notes.md"),
        "---\r\n珊瑚保育計畫\r\n---\r\n# 活動\r\n",
    )
    .unwrap();
    std::fs::write(root.join("list.txt"), "---\nPrice: Blueberry\n---\nApples").unwrap();
    std::fs::write(
        root.join("guide.md"),
        "---\ntitle: Example\n---\n# Travel\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let (ok, value) = command(&data, tmp.path(), args);
        assert!(ok, "{value}");
        value
    };
    run(&["library", "add", "--root", "docs", "--id", "docs"]);
    run(&["library", "index", "docs", "--no-embed"]);
    for (query, path, start) in [
        ("珊瑚保育", "notes.md", 1),
        ("Blueberry", "list.txt", 1),
        ("Travel", "guide.md", 4),
    ] {
        let answer = run(&["library", "find", query]);
        let hit = &answer["results"][0];
        assert_eq!(hit["path"], path, "{answer}");
        assert_eq!(hit["line_start"], start, "{answer}");
        assert!(hit["snippet"].as_str().unwrap().contains(query), "{answer}");
    }
    assert_eq!(
        run(&["library", "index", "docs", "--no-embed"])["files_changed"],
        0
    );
}

#[test]
fn incremental_deletes_metadata_and_read_only_root() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let original = "---\ntitle: Test\n---\n# 一\nparagraph #tag [[page#part|label]]\n# 二\nsecond\n# 三\nthird\n# 四\nfourth\n# 五\nfifth\n";
    std::fs::write(root.join("a.md"), original).unwrap();
    std::fs::write(root.join("invalid.txt"), [0xff]).unwrap();
    std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(root.join("ignored.txt"), "ignored").unwrap();
    let (ok, v) = command(
        &data,
        t.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "test",
        ],
    );
    assert!(ok, "{v}");
    let (ok, v) = command(
        &data,
        t.path(),
        &["library", "index", "test", "--show-skipped"],
    );
    assert!(ok, "{v}");
    assert_eq!(v["files_changed"], 1);
    assert_eq!(v["chunks_added"], 5);
    assert_eq!(v["skipped"][0]["path"], "invalid.txt");
    assert_eq!(
        std::fs::read_to_string(root.join("a.md")).unwrap(),
        original
    );
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    assert_eq!(
        db.query_row("SELECT part FROM schema_parts", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "ingest:1"
    );
    assert_eq!(std::fs::read(root.join("invalid.txt")).unwrap(), [0xff]);
    assert_eq!(std::fs::read(root.join("ignored.txt")).unwrap(), b"ignored");
    assert_eq!(
        std::fs::read(root.join(".gitignore")).unwrap(),
        b"ignored.txt\n"
    );
    let before = rows(&db);
    assert_eq!(before[0].1, "一");
    let meta: serde_json::Value = serde_json::from_str(&before[0].5).unwrap();
    assert_eq!(meta["front_matter"]["title"], "Test");
    assert_eq!(meta["tags"], serde_json::json!(["tag"]));
    assert_eq!(meta["links"], serde_json::json!(["page"]));
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    assert_eq!(v["files_changed"], 0);
    assert_eq!(v["chunks_added"], 0);
    assert_eq!(rows(&db), before);
    std::fs::write(root.join("a.md"), original.replace("third", "changed")).unwrap();
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    assert_eq!(v["chunks_added"], 1);
    assert_eq!(v["chunks_kept"], 4);
    assert_eq!(v["chunks_deleted"], 1);
    let after = rows(&db);
    for i in [0, 1, 3, 4] {
        assert_eq!(before[i].0, after[i].0);
    }
    assert_ne!(before[2].0, after[2].0);
    std::fs::remove_file(root.join("a.md")).unwrap();
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    assert_eq!(v["files_deleted"], 1);
    assert!(rows(&db).is_empty());
    let (ok, v) = command(&data, t.path(), &["library", "list"]);
    assert!(ok);
    assert_eq!(v["libraries"][0]["status"], "indexed");
    assert!(v["libraries"][0]["last_indexed_at"].is_string());
}
#[test]
fn lock_conflicts_and_gitignore_removes_previous_file() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.txt"), "content\n").unwrap();
    assert!(
        command(
            &data,
            t.path(),
            &[
                "library",
                "add",
                "--root",
                root.to_str().unwrap(),
                "--id",
                "test"
            ]
        )
        .0
    );
    assert!(command(&data, t.path(), &["library", "index", "test"]).0);
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(data.join("libraries/test/index.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(!ok);
    assert_eq!(v["error"]["code"], "Conflict");
    drop(lock);
    std::fs::write(root.join(".gitignore"), "a.txt\n").unwrap();
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    assert_eq!(v["files_deleted"], 1);
}

#[test]
fn newly_excluded_file_is_removed() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.md"), "# heading\ntext\n").unwrap();
    assert!(
        command(
            &data,
            t.path(),
            &[
                "library",
                "add",
                "--root",
                root.to_str().unwrap(),
                "--id",
                "test"
            ]
        )
        .0
    );
    assert!(command(&data, t.path(), &["library", "index", "test"]).0);
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .update("libraries", "test", None, &mut |r| {
            r.fields.insert(
                "exclude".into(),
                JsonValue::Array(vec![JsonValue::String("**/*.md".into())]),
            );
            Ok(Some(r.clone()))
        })
        .unwrap();
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    assert_eq!(v["files_deleted"], 1);
    assert_eq!(v["chunks_deleted"], 1);
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    assert!(rows(&db).is_empty());
}

#[test]
fn long_cjk_section_is_capped_and_lossless() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let input = format!("# 中文標題\n{}", "文字資料\n".repeat(3000));
    std::fs::write(root.join("a.md"), &input).unwrap();
    assert!(
        command(
            &data,
            t.path(),
            &[
                "library",
                "add",
                "--root",
                root.to_str().unwrap(),
                "--id",
                "test"
            ]
        )
        .0
    );
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let chunks = rows(&db);
    assert!(chunks.len() > 1);
    assert!(
        chunks
            .iter()
            .all(|c| c.1 == "中文標題"
                && wefton_foundation::token_estimate::est_tokens(&c.4) <= 1024)
    );
    assert!(chunks.windows(2).all(|p| p[0].3 + 1 == p[1].2));
    assert_eq!(
        chunks.iter().map(|c| c.4.as_str()).collect::<String>(),
        input
    );
    assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), input);
}

/// `library index` refuses the person's
/// red-listed and secret-named files before opening them, counts them by
/// reason without names, names them only with `--show-skipped`, and `find`
/// never returns their text.
#[test]
fn library_index_and_find_honor_red_list_through_cli() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("note.md"), "public SAFELIB-PUBLIC note\n").unwrap();
    std::fs::write(
        root.join("customer-data.csv"),
        "SAFELIB-CLI-REDLIST-MARKER secret customer record\n",
    )
    .unwrap();
    std::fs::write(
        root.join("my-credentials.md"),
        "SAFELIB-CLI-CRED secret by file name\n",
    )
    .unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("red-list.txt"), "customer-data.csv\n").unwrap();
    let (ok, v) = command(
        &data,
        t.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "test",
            "--include",
            "*.md",
            "--include",
            "*.csv",
        ],
    );
    assert!(ok, "{v}");
    let (ok, v) = command(&data, t.path(), &["library", "index", "test"]);
    assert!(ok, "{v}");
    assert_eq!(v["skip_counts"]["red_listed"], 1, "{v}");
    assert_eq!(v["skip_counts"]["secret_name"], 1, "{v}");
    assert_eq!(v["skipped"], serde_json::json!([]), "{v}");
    let (ok, v) = command(
        &data,
        t.path(),
        &["library", "index", "test", "--show-skipped"],
    );
    assert!(ok, "{v}");
    let names: Vec<&str> = v["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["path"].as_str())
        .collect();
    assert!(names.contains(&"customer-data.csv"), "{v}");
    assert!(names.contains(&"my-credentials.md"), "{v}");
    for query in ["SAFELIB-CLI-REDLIST", "SAFELIB-CLI-CRED"] {
        let (ok, v) = command(&data, t.path(), &["library", "find", query]);
        assert!(ok, "{v}");
        let paths: Vec<&str> = v["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["path"].as_str())
            .collect();
        assert!(
            !paths.contains(&"customer-data.csv") && !paths.contains(&"my-credentials.md"),
            "{query}: {v}"
        );
    }
    let (ok, v) = command(&data, t.path(), &["library", "status"]);
    assert!(ok, "{v}");
    assert_eq!(v["libraries"][0]["skip_counts"]["red_listed"], 1, "{v}");
    assert!(v["libraries"][0].get("skipped").is_none(), "{v}");
    let (ok, v) = command(&data, t.path(), &["library", "status", "--show-skipped"]);
    assert!(ok, "{v}");
    assert!(
        v["libraries"][0]["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["path"] == "customer-data.csv"),
        "{v}"
    );
}

#[cfg(unix)]
#[test]
fn alias_of_registered_library_cannot_be_indexed_twice_in_one_scope() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let root = t.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&root, t.path().join("shortcut")).unwrap();
    let add = |path, id| {
        command(
            &data,
            t.path(),
            &["library", "add", "--root", path, "--id", id],
        )
    };
    let (ok, first) = add("shortcut", "first");
    assert!(ok, "{first}");
    for (path, id) in [("shortcut", "again"), ("docs", "direct")] {
        let (ok, duplicate) = add(path, id);
        assert!(!ok, "{duplicate}");
        assert_eq!(duplicate["error"]["code"], "Conflict", "{duplicate}");
        assert!(!data.join("libraries").join(id).exists());
    }
    let (ok, listed) = command(&data, t.path(), &["library", "list"]);
    assert!(ok, "{listed}");
    assert_eq!(listed["libraries"].as_array().unwrap().len(), 1, "{listed}");
}

#[cfg(target_os = "linux")]
#[test]
fn library_index_reports_unreadable_files_and_keeps_readable_siblings() {
    use std::os::unix::fs::OpenOptionsExt;

    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    let data = t.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("note.md"), "bluebirdchapter\n").unwrap();
    std::fs::write(root.join("page.txt"), "previouschapter\n").unwrap();
    let (ok, added) = command(
        &data,
        t.path(),
        &["library", "add", "--root", "root", "--id", "docs"],
    );
    assert!(ok, "{added}");
    let (ok, initial) = command(&data, t.path(), &["library", "index", "docs"]);
    assert!(ok, "{initial}");
    assert_eq!(initial["files_changed"], 2, "{initial}");
    std::fs::remove_file(root.join("page.txt")).unwrap();
    let inaccessible = ["sheet.xlsx", "page.txt", "picture.png"];
    for name in inaccessible {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o000)
            .open(root.join(name))
            .unwrap();
    }
    // A privileged test user can still read mode-zero files.
    if std::fs::File::open(root.join("page.txt")).is_ok() {
        eprintln!("SKIP: privileged user bypasses file permissions");
        return;
    }
    for action in ["index", "status"] {
        let (ok, reply) = command(&data, t.path(), &["library", action, "docs"]);
        assert!(ok, "{reply}");
        let report = if action == "status" {
            &reply["libraries"][0]
        } else {
            &reply
        };
        assert_eq!(report["skip_counts"]["other"], 3, "{report}");
        assert_eq!(report["skip_counts"]["total_skipped"], 3, "{report}");
        for name in inaccessible {
            assert!(
                report["skipped"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["path"] == name && entry["reason"] == "unreadable"),
                "{report}"
            );
        }
    }
    let (ok, found) = command(&data, t.path(), &["library", "find", "bluebirdchapter"]);
    assert!(ok, "{found}");
    assert_eq!(found["results"][0]["path"], "note.md", "{found}");
    let (ok, old) = command(&data, t.path(), &["library", "find", "previouschapter"]);
    assert!(ok, "{old}");
    assert_eq!(old["results"], serde_json::json!([]), "{old}");
    for name in inaccessible {
        std::fs::remove_file(root.join(name)).unwrap();
    }
    std::fs::write(root.join("page.txt"), "recoveredchapter\n").unwrap();
    let (ok, resumed) = command(&data, t.path(), &["library", "index", "docs"]);
    assert!(ok, "{resumed}");
    assert_eq!(resumed["skip_counts"]["total_skipped"], 0, "{resumed}");
    assert_eq!(resumed["files_changed"], 1, "{resumed}");
}

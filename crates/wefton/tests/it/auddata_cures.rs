#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn wefton_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

fn run_cli(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    let mut cmd = wefton_testkit::wefton_command_from(wefton_bin());
    cmd.env_clear();
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
    cmd.args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .output()
        .expect("spawn wefton")
}

fn init_git_repo(repo: &Path) {
    std::fs::create_dir_all(repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
    };
    run_git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@e.invalid",
        "commit",
        "-qm",
        "init",
    ]);
}

fn setup_data_dir_and_project(home: &Path, data: &Path, repo: &Path) -> String {
    std::fs::create_dir_all(home).unwrap();
    std::fs::create_dir_all(data).unwrap();
    std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let data_s = data.to_str().unwrap();
    let repo_s = repo.to_str().unwrap();
    let _ = run_cli(
        home,
        repo,
        &[
            "setup",
            "--defaults",
            "--no-project",
            "--data-dir",
            data_s,
            "--actor",
            "human:test",
        ],
    );
    let open = run_cli(
        home,
        repo,
        &[
            "project",
            "open",
            "--name",
            "paud",
            "--repo",
            repo_s,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        open.status.success(),
        "project open failed: stdout={} stderr={}",
        String::from_utf8_lossy(&open.stdout),
        String::from_utf8_lossy(&open.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    val["id"].as_str().unwrap().to_owned()
}

/// Cure #1: Pre-upgrade SQLite safety copies must not leave `-wal`/`-shm` sidecars
/// and must survive `prune_snapshots` even when the clock jumps backward.
#[test]
fn real_iso_auddata_pre_upgrade_snapshot_no_sidecars_and_survives_backward_clock() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    // Seed two existing snapshots with timestamps 1 day ahead of wall clock,
    // simulating a clock that jumped 1 day backward before the 3rd upgrade.
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let future_1 = format!(
        "wefton.db.pre-upgrade-2-to-6-{}-111.sqlite",
        now_ns + 86_400_000_000_000
    );
    let future_2 = format!(
        "wefton.db.pre-upgrade-2-to-6-{}-222.sqlite",
        now_ns + 86_400_000_000_001
    );
    std::fs::write(data.join(&future_1), b"older-future-1").unwrap();
    std::fs::write(data.join(&future_2), b"older-future-2").unwrap();

    // Backdate root WAL store to user_version=2 so the next CLI write triggers upgrade.
    {
        let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute("DROP TABLE IF EXISTS store_meta", []).unwrap();
    }

    let write = run_cli(
        &home,
        &repo,
        &[
            "project",
            "limits",
            "set",
            "heartbeat_s=13",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        write.status.success(),
        "upgrade write failed: stderr={}",
        String::from_utf8_lossy(&write.stderr)
    );

    let names: Vec<String> = std::fs::read_dir(&data)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let sidecars: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("wefton.db.pre-upgrade-") && !n.ends_with(".sqlite"))
        .collect();
    assert!(
        sidecars.is_empty(),
        "pre-upgrade snapshot left orphaned sidecars: {sidecars:?}"
    );
    let snaps: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("wefton.db.pre-upgrade-") && n.ends_with(".sqlite"))
        .collect();
    assert_eq!(snaps.len(), 2, "expected 2 snapshots kept, got {snaps:?}");
    assert!(
        snaps
            .iter()
            .any(|n| n.as_str() != future_1 && n.as_str() != future_2),
        "newly created snapshot was pruned under backward clock: {snaps:?}"
    );

    for name in snaps {
        assert!(wefton_foundation::data_layout::made_by_wefton(name));
    }
}

fn write_brief(dir: &Path) -> PathBuf {
    let brief = dir.join("brief.md");
    std::fs::write(
        &brief,
        "Add greeting.\n\ngoal: add hi to a.txt\nacceptance: test -f a.txt\nconstraints: change only a.txt\n",
    )
    .unwrap();
    brief
}

/// Cure #2: Legacy v0 and v1 SQLite stores (pre-`protected_pending` records table)
/// must be readable through read-only CLI commands and upgrade cleanly to v6 through
/// normal CLI write commands.
#[test]
fn real_iso_auddata_v0_and_v1_stores_read_and_upgrade_through_cli() {
    for legacy_ver in [0_i64, 1_i64] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let repo = tmp.path().join("repo");
        init_git_repo(&repo);
        let project_id = setup_data_dir_and_project(&home, &data, &repo);
        let brief = write_brief(tmp.path());
        let data_s = data.to_str().unwrap();

        let tc = run_cli(
            &home,
            &repo,
            &[
                "task",
                "create",
                "--json",
                "--brief-file",
                brief.to_str().unwrap(),
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        );
        assert!(tc.status.success(), "seed task create failed: {tc:?}");

        for db_path in [
            data.join("wefton.db"),
            data.join("projects").join(&project_id).join("wefton.db"),
        ] {
            let rows: Vec<(String, String, i64, String)> = {
                let conn = rusqlite::Connection::open(&db_path).unwrap();
                let mut stmt = conn
                    .prepare("SELECT collection, id, version, body FROM records")
                    .unwrap();
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            };
            for suffix in ["", "-wal", "-shm"] {
                let p = PathBuf::from(format!("{}{suffix}", db_path.display()));
                let _ = std::fs::remove_file(p);
            }
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode=DELETE;
                 CREATE TABLE records (
                     collection TEXT NOT NULL,
                     id TEXT NOT NULL,
                     version INTEGER NOT NULL,
                     body TEXT NOT NULL,
                     PRIMARY KEY (collection, id)
                 );",
            )
            .unwrap();
            for (c, id, v, body) in &rows {
                conn.execute(
                    "INSERT INTO records(collection, id, version, body) VALUES(?1,?2,?3,?4)",
                    rusqlite::params![c, id, v, body],
                )
                .unwrap();
            }
            conn.pragma_update(None, "user_version", legacy_ver)
                .unwrap();
        }

        for args in [
            vec!["status", "--data-dir", data_s],
            vec![
                "task",
                "list",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
            vec![
                "settings",
                "show",
                "--project",
                &project_id,
                "--data-dir",
                data_s,
            ],
        ] {
            let res = run_cli(&home, &repo, &args);
            assert!(
                res.status.success(),
                "v{legacy_ver} read {args:?} failed: stderr={}",
                String::from_utf8_lossy(&res.stderr)
            );
        }

        let lim = run_cli(
            &home,
            &repo,
            &[
                "project",
                "limits",
                "set",
                "heartbeat_s=15",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        );
        assert!(
            lim.status.success(),
            "v{legacy_ver} project limits set failed: stderr={}",
            String::from_utf8_lossy(&lim.stderr)
        );
        let tc2 = run_cli(
            &home,
            &repo,
            &[
                "task",
                "create",
                "--json",
                "--request-id",
                "post-upgrade-v0v1",
                "--brief-file",
                brief.to_str().unwrap(),
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        );
        assert!(
            tc2.status.success(),
            "v{legacy_ver} post-upgrade task create failed: stdout={} stderr={}",
            String::from_utf8_lossy(&tc2.stdout),
            String::from_utf8_lossy(&tc2.stderr)
        );

        for db_path in [
            data.join("wefton.db"),
            data.join("projects").join(&project_id).join("wefton.db"),
        ] {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let uv: i64 = conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert_eq!(uv, 6, "v{legacy_ver} DB did not upgrade to v6: {db_path:?}");
            let has_col: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('records') WHERE name='protected_pending')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(has_col, "protected_pending missing after upgrade");
        }
    }
}

/// Cure #3: Legacy `library.db` whose `tier2_pages` predates `retries`, `page_hash`,
/// `render_hash`, `verified` must upgrade cleanly during `wefton library index`.
#[test]
fn real_iso_auddata_legacy_library_tier2_upgrades_on_index() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    let lib_src = tmp.path().join("lib_src");
    init_git_repo(&repo);
    std::fs::create_dir_all(&lib_src).unwrap();
    std::fs::write(lib_src.join("doc.md"), "# Doc\nalpha beta gamma\n").unwrap();
    let _ = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    let add = run_cli(
        &home,
        &repo,
        &[
            "library",
            "add",
            "--root",
            lib_src.to_str().unwrap(),
            "--id",
            "lib1",
            "--data-dir",
            data_s,
            "--json",
        ],
    );
    assert!(add.status.success(), "library add failed: {add:?}");
    let idx1 = run_cli(
        &home,
        &repo,
        &[
            "library",
            "index",
            "lib1",
            "--no-embed",
            "--data-dir",
            data_s,
            "--json",
        ],
    );
    assert!(idx1.status.success(), "initial index failed: {idx1:?}");

    let ldb = data.join("libraries").join("lib1").join("library.db");
    {
        let conn = rusqlite::Connection::open(&ldb).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS tier2_pages;
             CREATE TABLE tier2_pages(
                 path TEXT NOT NULL,
                 page INTEGER NOT NULL,
                 file_hash TEXT NOT NULL,
                 reason TEXT NOT NULL,
                 status TEXT NOT NULL,
                 vendor TEXT,
                 reading TEXT,
                 verify_vendor TEXT,
                 verify_reading TEXT,
                 tokens_in INTEGER NOT NULL DEFAULT 0,
                 tokens_out INTEGER NOT NULL DEFAULT 0,
                 updated_ns INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY(path, page, file_hash)
             );
             INSERT INTO tier2_pages VALUES('doc.md', 1, 'deadbeef', 'scan', 'done', 'v1', 'hello', NULL, NULL, 10, 5, 100);",
        )
        .unwrap();
    }

    let idx2 = run_cli(
        &home,
        &repo,
        &[
            "library",
            "index",
            "lib1",
            "--no-embed",
            "--data-dir",
            data_s,
            "--json",
        ],
    );
    assert!(
        idx2.status.success(),
        "library index failed on legacy tier2_pages: stdout={} stderr={}",
        String::from_utf8_lossy(&idx2.stdout),
        String::from_utf8_lossy(&idx2.stderr)
    );

    let conn = rusqlite::Connection::open(&ldb).unwrap();
    for col in ["retries", "page_hash", "render_hash", "verified"] {
        let present: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tier2_pages') WHERE name=?1)",
                [col],
                |r| r.get(0),
            )
            .unwrap();
        assert!(present, "tier2_pages missing upgraded column {col}");
    }
}

/// Cure #4: `wefton settings set runner.start_at_login` must refuse writes when
/// `format_write_min > STORE_FORMAT`, and must create `config/` (0700) and
/// `config/runner-login.json` (0600) privately regardless of umask.
#[test]
fn real_iso_auddata_start_at_login_respects_format_write_min_and_private_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let _ = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    {
        let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
        conn.execute(
            "UPDATE store_meta SET value='2' WHERE key='format_write_min'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE store_meta SET value='0.2.0' WHERE key='last_written_by'",
            [],
        )
        .unwrap();
    }
    let refused = run_cli(
        &home,
        &repo,
        &[
            "settings",
            "set",
            "runner.start_at_login",
            "false",
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        !refused.status.success(),
        "runner.start_at_login bypassed format_write_min=2: stdout={}",
        String::from_utf8_lossy(&refused.stdout)
    );
    assert!(
        !data.join("config").join("runner-login.json").exists(),
        "runner-login.json must not be created when format_write_min=2"
    );

    {
        let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
        conn.execute(
            "UPDATE store_meta SET value='1' WHERE key='format_write_min'",
            [],
        )
        .unwrap();
    }
    let ok = run_cli(
        &home,
        &repo,
        &[
            "settings",
            "set",
            "runner.start_at_login",
            "false",
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        ok.status.success(),
        "runner.start_at_login failed: stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let dir_mode = std::fs::metadata(data.join("config"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    let file_mode = std::fs::metadata(data.join("config").join("runner-login.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "config/ must be 0700, got {dir_mode:04o}");
    assert_eq!(
        file_mode, 0o600,
        "config/runner-login.json must be 0600, got {file_mode:04o}"
    );
}

/// Cure #5: `wefton status` (a read-only command) must succeed on a `format_write_min=2`
/// store even when a project record still holds legacy `policy.limits.review.mode`.
#[test]
fn real_iso_auddata_status_reads_legacy_review_mode_on_format_write_min_2() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    {
        let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
        let raw: String = conn
            .query_row(
                "SELECT body FROM records WHERE collection='projects' AND id=?1",
                [&project_id],
                |r| r.get(0),
            )
            .unwrap();
        let mut body: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let pol = body["policy"].as_object_mut().unwrap();
        pol.remove("review");
        pol.entry("limits")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .unwrap()
            .insert("review".into(), serde_json::json!({"mode": "single"}));
        conn.execute(
            "UPDATE records SET body=?1 WHERE collection='projects' AND id=?2",
            rusqlite::params![body.to_string(), &project_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE store_meta SET value='2' WHERE key='format_write_min'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE store_meta SET value='0.2.0' WHERE key='last_written_by'",
            [],
        )
        .unwrap();
    }

    let status = run_cli(&home, &repo, &["status", "--data-dir", data_s]);
    assert!(
        status.status.success(),
        "read-only `wefton status` failed on format_write_min=2 with legacy review.mode: stderr={}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// Cure #6: the layout still identifies these entries for doctor and backup.
#[test]
fn auddata_recognizes_review_trust_and_migration_leftovers() {
    for name in [
        "review-trust",
        ".audit-migrate-99999",
        ".wefton-migrate-1798502396-99999.tmp-journal",
    ] {
        assert!(
            wefton_foundation::data_layout::made_by_wefton(name),
            "{name}"
        );
    }
}

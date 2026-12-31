//! ACCEPTANCE: publish_atomic, read-only opener, lock holder, metadata verification.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use wefton_code_index::builder::{BaseBuildRequest, build_base_index, build_base_index_with};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{
    GenerationPointer, GenerationPublisher, GenerationReader, PublishHook, PublishSpec,
    PublishStage, RepoIndexPaths, RepoLock,
};
use wefton_code_index::schema::set_meta;
use wefton_code_index::structure::NoGrammarsExtractor;
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::support::{ScratchDir, commit_all, init_git_repo, write_file};

/// Real-crash publish hook executed inside a child process: signals stdout at `target` stage
/// and blocks until the parent terminates the process via OS `SIGKILL` (`child.kill()`),
/// guaranteeing zero Rust unwinding, zero `Drop`, and zero temp-file cleanup.
struct WaitForKillAtStage {
    target: PublishStage,
}

impl PublishHook for WaitForKillAtStage {
    fn on_stage(&mut self, stage: PublishStage) -> Result<(), WeftonError> {
        if stage == self.target {
            println!("STAGE_REACHED:{stage:?}");
            let _ = std::io::stdout().flush();
            crate::support::wait_for_parent();
        }
        Ok(())
    }
}

fn parse_stage(raw: &str) -> PublishStage {
    match raw {
        "BeforeCreateTemp" => PublishStage::BeforeCreateTemp,
        "AfterCreateTemp" => PublishStage::AfterCreateTemp,
        "AfterSchemaInit" => PublishStage::AfterSchemaInit,
        "AfterPopulate" => PublishStage::AfterPopulate,
        "AfterMetaWrite" => PublishStage::AfterMetaWrite,
        "AfterFinalizeDb" => PublishStage::AfterFinalizeDb,
        "AfterSyncDb" => PublishStage::AfterSyncDb,
        "AfterRenameDb" => PublishStage::AfterRenameDb,
        "AfterWriteTempPointer" => PublishStage::AfterWriteTempPointer,
        "AfterSyncTempPointer" => PublishStage::AfterSyncTempPointer,
        other => panic!("unknown stage: {other}"),
    }
}

fn spawn_and_sigkill_at_stage(test_name: &str, envs: &[(&str, String)], stage: PublishStage) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([test_name, "--exact", "--nocapture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn publisher child for real SIGKILL");
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let expected = format!("STAGE_REACHED:{stage:?}");
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "child exited before reaching {expected}");
        if line.contains(&expected) {
            break;
        }
    }
    child.kill().expect("SIGKILL publisher child");
    let st = child.wait().expect("reap SIGKILLed publisher child");
    assert!(
        !st.success(),
        "killed publisher child must terminate abnormally at {stage:?}"
    );
}

const KILL_STAGES: &[PublishStage] = &[
    PublishStage::BeforeCreateTemp,
    PublishStage::AfterCreateTemp,
    PublishStage::AfterSchemaInit,
    PublishStage::AfterPopulate,
    PublishStage::AfterMetaWrite,
    PublishStage::AfterFinalizeDb,
    PublishStage::AfterSyncDb,
    PublishStage::AfterRenameDb,
    PublishStage::AfterWriteTempPointer,
    PublishStage::AfterSyncTempPointer,
];

#[test]
fn publish_atomic_20_seeded_kills_with_concurrent_reader() {
    // Child helper mode: execute the REAL production builder and block at the seeded stage
    // until parent sends OS SIGKILL.
    if let Ok(stage_raw) = std::env::var("WEFTON_CI02_KILL_STAGE") {
        let data_dir = std::path::PathBuf::from(std::env::var("WEFTON_CI02_KILL_DATA").unwrap());
        let repo_root = std::path::PathBuf::from(std::env::var("WEFTON_CI02_KILL_REPO").unwrap());
        let commit = std::env::var("WEFTON_CI02_KILL_COMMIT").unwrap();
        let ts: u64 = std::env::var("WEFTON_CI02_KILL_TS")
            .unwrap()
            .parse()
            .unwrap();
        let req = BaseBuildRequest {
            data_dir,
            repo_id: "repo-atomic".into(),
            repo_root,
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(ts),
        };
        let backend = Fts5TrigramBackend::default();
        let extractor = NoGrammarsExtractor;
        let mut hook = WaitForKillAtStage {
            target: parse_stage(&stage_raw),
        };
        let _ = build_base_index_with(
            &req,
            &backend,
            &extractor,
            &mut hook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        );
        panic!("child must be terminated by parent SIGKILL at {stage_raw}");
    }

    let seed: u64 = 0xC102_2026_1218;
    let mut rng = ChaCha8Rng::seed_from_u64(seed);

    let scratch = ScratchDir::new("ci02-atomic");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(&repo_root, "src/lib.rs", b"pub fn alpha() -> u32 { 1 }\n");
    let commit1 = commit_all(&repo_root, "commit 1");
    // Alternate two small trees so every attempted replacement differs from
    // CURRENT and the reader knows exactly how many rows belong to each commit.
    write_file(&repo_root, "src/second.rs", b"pub fn beta() -> u32 { 2 }\n");
    let commit2 = commit_all(&repo_root, "commit 2");

    let req1 = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-atomic".into(),
        repo_root: repo_root.clone(),
        rev: commit1.clone(),
        exclusions: ExclusionConfig::default(),
        published_at_ms: Some(1_000_000),
    };
    let initial = build_base_index(&req1, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("initial base build");
    assert_eq!(initial.pointer.commit, commit1);

    let paths = RepoIndexPaths::new(&data_dir, "repo-atomic").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let reader_opens = Arc::new(AtomicU64::new(0));
    let reader_paths = paths.clone();
    let reader_commits = [commit1.clone(), commit2.clone()];
    let reader_stop = Arc::clone(&stop);
    let reader_counter = Arc::clone(&reader_opens);

    let (ready, started) = std::sync::mpsc::sync_channel(0);
    let reader = thread::spawn(move || {
        while !reader_stop.load(Ordering::Relaxed) {
            let opened = GenerationReader::open_base(&reader_paths)
                .expect("concurrent reader must always open a complete, verified generation");
            let file_count: i64 = opened
                .conn
                .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
                .expect("query files count");
            let expected = if opened.pointer.commit == reader_commits[0] {
                1
            } else {
                assert_eq!(opened.pointer.commit, reader_commits[1]);
                2
            };
            assert_eq!(
                file_count, expected,
                "opened generation must have complete rows"
            );
            if reader_counter.fetch_add(1, Ordering::Relaxed) == 0 {
                ready.send(()).unwrap();
            }
        }
    });

    started
        .recv()
        .expect("reader must open the initial generation");
    let mut killed = 0usize;
    let mut published = 0usize;

    let mut current = initial.pointer;
    for round in 0..20usize {
        let commit = if current.commit == commit1 {
            &commit2
        } else {
            &commit1
        };
        let ts = 1_000_000 + (round as u64 + 1) * 1000;
        let stage = KILL_STAGES[(rng.next_u64() as usize) % KILL_STAGES.len()];

        spawn_and_sigkill_at_stage(
            "publish_atomic::publish_atomic_20_seeded_kills_with_concurrent_reader",
            &[
                ("WEFTON_CI02_KILL_STAGE", format!("{stage:?}")),
                (
                    "WEFTON_CI02_KILL_DATA",
                    data_dir.to_string_lossy().into_owned(),
                ),
                (
                    "WEFTON_CI02_KILL_REPO",
                    repo_root.to_string_lossy().into_owned(),
                ),
                ("WEFTON_CI02_KILL_COMMIT", commit.clone()),
                ("WEFTON_CI02_KILL_TS", ts.to_string()),
            ],
            stage,
        );
        killed += 1;

        // Immediately after real SIGKILL: status reports interrupted lock and old gen still opens!
        let st = wefton_code_index::builder::read_index_status(&paths);
        assert!(
            st.lock_stale,
            "round {round} ({stage:?}): status must detect unclean SIGKILLed holder via OS lock"
        );
        assert_eq!(st.state, "ready");
        assert_eq!(st.index_commit.as_ref(), Some(&current.commit));
        assert_eq!(
            GenerationPointer::read_file(&paths.base_pointer_path()).unwrap(),
            current
        );

        // Every alternate round publishes a clean replacement (OS lock immediately acquires & cleans temps).
        if round % 2 == 0 {
            let req = BaseBuildRequest {
                data_dir: data_dir.clone(),
                repo_id: "repo-atomic".into(),
                repo_root: repo_root.clone(),
                rev: commit.clone(),
                exclusions: ExclusionConfig::default(),
                published_at_ms: Some(ts + 1),
            };
            let rep = build_base_index(&req, &wefton_foundation::git_repo::GitRepo::wefton_made())
                .expect("clean publish after real SIGKILL");
            assert_eq!(&rep.pointer.commit, commit);
            current = rep.pointer;
            let ver = wefton_code_index::overlay::verify_index(&paths).expect("verify");
            assert!(ver.ok, "verify failed after recovery: {:?}", ver.issues);
            published += 1;
        }
    }

    stop.store(true, Ordering::Relaxed);
    reader.join().expect("reader thread clean exit");
    let opens = reader_opens.load(Ordering::Relaxed);
    assert_eq!(killed, 20);
    assert_eq!(published, 10);
    assert!(opens > 0, "concurrent reader must execute opens");
    eprintln!(
        "CI-02 publish_atomic (real child SIGKILL): seed={seed:#x} killed={killed} published={published} concurrent_reader_opens={opens}"
    );
}

#[test]
fn reader_refuses_mismatched_metadata_and_creates_no_files_in_readonly_dir() {
    let scratch = ScratchDir::new("ci02-ro-meta");
    let data_dir = scratch.path.join("data");
    let paths = RepoIndexPaths::new(&data_dir, "repo-meta").unwrap();
    let commit = "1111111111111111111111111111111111111111";

    let spec = PublishSpec::base("repo-meta", commit);
    let ptr = GenerationPublisher::publish(&paths, &spec, |conn| {
        conn.execute(
            "INSERT INTO files(file_id, path, blob_id, content_sha256, language, layer, size_bytes, line_count, is_tombstone) \
             VALUES (1, 'a.rs', '2222222222222222222222222222222222222222', '00', NULL, 'I1', 4, 1, 0)",
            [],
        )
        .unwrap();
        Ok(())
    })
    .expect("publish base");

    // Verify no -wal/-shm/-journal sidecar exists.
    let entries_before: Vec<String> = fs::read_dir(&paths.repo_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !entries_before
            .iter()
            .any(|n| n.ends_with("-wal") || n.ends_with("-shm") || n.ends_with("-journal")),
        "unexpected journal sidecar: {entries_before:?}"
    );

    let db_path = paths.repo_dir.join(&ptr.filename);
    // Windows ignores the read-only attribute on directories. Protect the
    // actual DB there and check for new sidecars on both platforms.
    #[cfg(windows)]
    let original = fs::metadata(&db_path).unwrap().permissions();
    #[cfg(windows)]
    {
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&db_path, readonly).unwrap();
        assert!(fs::File::options().write(true).open(&db_path).is_err());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&paths.repo_dir, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let opened = GenerationReader::open_base(&paths).expect("open immutable generation");
    assert_eq!(opened.pointer.commit, commit);
    let count: i64 = opened
        .conn
        .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    drop(opened);

    let entries_after: Vec<String> = fs::read_dir(&paths.repo_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries_before, entries_after,
        "reader must create zero files"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&paths.repo_dir, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(windows)]
    fs::set_permissions(&db_path, original).unwrap();

    // Wrong repo_id request must fail with index_repo_id_mismatch.
    let err = GenerationReader::open_base_in_dir(&paths.repo_dir, "other-repo")
        .err()
        .expect("wrong repo_id must be refused");
    assert_eq!(
        err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("index_repo_id_mismatch")
    );

    // Swap DB meta commit to mismatch pointer -> must refuse with index_commit_mismatch.
    let rw = rusqlite::Connection::open(&db_path).unwrap();
    set_meta(
        &rw,
        "commit_oid",
        "9999999999999999999999999999999999999999",
    )
    .unwrap();
    drop(rw);
    let err = GenerationReader::open_base(&paths)
        .err()
        .expect("mismatched commit must be refused");
    assert_eq!(
        err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("index_commit_mismatch")
    );

    // Corrupt pointer JSON -> must fail cleanly.
    fs::write(paths.base_pointer_path(), b"{not-json").unwrap();
    let err = GenerationPointer::read_file(&paths.base_pointer_path()).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn build_status_replacement_preserves_an_open_reader() {
    use wefton_code_index::lock_lease::{
        LAST_BUILD_STATUS_FILE, read_last_build_status, record_build_outcome,
    };

    let scratch = ScratchDir::new("ci02-status");
    let paths = RepoIndexPaths::new(&scratch.path, "repo-status").unwrap();
    record_build_outcome(&paths, false, Some("interrupted_build"), None);
    let old = fs::File::open(paths.repo_dir.join(LAST_BUILD_STATUS_FILE)).unwrap();

    record_build_outcome(&paths, true, None, None);
    assert_eq!(read_last_build_status(&paths).unwrap()["ok"], true);
    let previous: serde_json::Value = serde_json::from_reader(old).unwrap();
    assert_eq!(previous["reason"], "interrupted_build");
}

#[test]
fn mkdir_lock_records_holder_identity_and_blocks_second_holder() {
    let scratch = ScratchDir::new("ci02-lock");
    let paths = RepoIndexPaths::new(&scratch.path.join("data"), "repo-lock").unwrap();

    let lock1 = RepoLock::acquire(&paths, "build_base").expect("acquire lock");
    let holder = RepoLock::read_holder(&paths)
        .expect("read holder")
        .expect("holder present");
    assert_eq!(holder["pid"], std::process::id());
    assert_eq!(holder["purpose"], "build_base");

    let err = RepoLock::acquire(&paths, "second_build").expect_err("second lock must conflict");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains("build_base"), "{err:?}");
    drop(lock1);

    assert!(RepoLock::read_holder(&paths).unwrap().is_none());
    let _lock2 = RepoLock::acquire(&paths, "after_release").expect("re-acquire after drop");
}

#[test]
fn non_ascii_data_dir_builds_opens_and_queries_cleanly() {
    let scratch = ScratchDir::new("ci02-unicode-dir");
    let data_dir = scratch.path.join("資料-テスト");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/lib.rs",
        b"pub fn hello_unicode_probe() -> u32 { 77 }\n",
    );
    let commit = commit_all(&repo_root, "unicode data dir");

    let req = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-unicode".into(),
        repo_root: repo_root.clone(),
        rev: commit.clone(),
        exclusions: ExclusionConfig::default(),
        published_at_ms: Some(2_000_000),
    };
    let rep = build_base_index(&req, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("build under non-ASCII data dir");
    assert_eq!(rep.pointer.commit, commit);

    let paths = RepoIndexPaths::new(&data_dir, "repo-unicode").unwrap();
    let opened = GenerationReader::open_base(&paths).expect("open base under non-ASCII data dir");
    assert_eq!(opened.pointer.commit, commit);
    drop(opened);

    let status = wefton_code_index::builder::read_index_status(&paths);
    assert_eq!(
        status.state, "ready",
        "non-ASCII status must be ready: {:?}",
        status.degraded_reason
    );

    let mut find_req = wefton_code_index::query::FindRequest::for_paths(
        wefton_code_index::query::FindSubcommand::Text,
        "hello_unicode_probe",
        &paths,
    );
    find_req.worktree_root = Some(repo_root);
    let resp = crate::support::find(&find_req).expect("find under non-ASCII dir");
    assert_eq!(resp.envelope["index"], "ready");
    assert_eq!(resp.envelope["data"]["results"][0]["path"], "src/lib.rs");
}

#[test]
fn reader_refuses_schema_grammar_base_commit_and_missing_meta_mismatches() {
    let scratch = ScratchDir::new("ci02-full-meta");
    let data_dir = scratch.path.join("data");
    let paths = RepoIndexPaths::new(&data_dir, "repo-full-meta").unwrap();
    let c1 = "1111111111111111111111111111111111111111";
    let c2 = "2222222222222222222222222222222222222222";

    let base_spec = PublishSpec::base("repo-full-meta", c1);
    let base_ptr = GenerationPublisher::publish(&paths, &base_spec, |_| Ok(())).unwrap();
    let base_db = paths.repo_dir.join(&base_ptr.filename);

    // 1. Mismatched schema_version must be refused.
    {
        let rw = rusqlite::Connection::open(&base_db).unwrap();
        set_meta(&rw, "schema_version", "code-index:999").unwrap();
    }
    assert!(
        GenerationReader::open_base(&paths).is_err(),
        "mismatched schema_version must be refused"
    );

    // 2. Deleted schema_version must be refused (no unwrap_or_default acceptance).
    {
        let rw = rusqlite::Connection::open(&base_db).unwrap();
        rw.execute("DELETE FROM meta WHERE key = 'schema_version'", [])
            .unwrap();
    }
    assert!(
        GenerationReader::open_base(&paths).is_err(),
        "missing schema_version must be refused"
    );

    // Restore schema_version, mismatch grammar_version -> must be refused.
    {
        let rw = rusqlite::Connection::open(&base_db).unwrap();
        set_meta(&rw, "schema_version", &base_ptr.schema_version).unwrap();
        set_meta(&rw, "grammar_version", "grammars:tampered:99").unwrap();
    }
    assert!(
        GenerationReader::open_base(&paths).is_err(),
        "mismatched grammar_version must be refused"
    );

    // 3. Overlay base_commit mismatch must be refused.
    let ov_spec = PublishSpec::overlay("repo-full-meta", "sp1", c2, c1);
    let ov_ptr = GenerationPublisher::publish(&paths, &ov_spec, |_| Ok(())).unwrap();
    let ov_db = paths.repo_dir.join(&ov_ptr.filename);
    {
        let rw = rusqlite::Connection::open(&ov_db).unwrap();
        set_meta(
            &rw,
            "base_commit",
            "9999999999999999999999999999999999999999",
        )
        .unwrap();
    }
    assert!(
        GenerationReader::open_overlay(&paths, "sp1").is_err(),
        "mismatched overlay base_commit must be refused"
    );

    // 4. Overlay pointer omitting/nulling base_commit must also be refused (fail closed).
    {
        let rw = rusqlite::Connection::open(&ov_db).unwrap();
        set_meta(&rw, "base_commit", c1).unwrap();
    }
    let ov_ptr_path = paths.overlay_pointer_path("sp1").unwrap();
    let mut ptr_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ov_ptr_path).unwrap()).unwrap();
    ptr_json.as_object_mut().unwrap().remove("base_commit");
    std::fs::write(&ov_ptr_path, ptr_json.to_string()).unwrap();
    assert!(
        GenerationReader::open_overlay(&paths, "sp1").is_err(),
        "overlay pointer missing base_commit must be refused"
    );
}

#[test]
fn reader_refuses_future_schema_version_when_pointer_and_meta_agree() {
    let scratch = ScratchDir::new("ci-future-schema");
    let data_dir = scratch.path.join("data");
    let paths = RepoIndexPaths::new(&data_dir, "repo-future").unwrap();
    let c1 = "3333333333333333333333333333333333333333";
    let base_ptr =
        GenerationPublisher::publish(&paths, &PublishSpec::base("repo-future", c1), |_| Ok(()))
            .unwrap();
    let base_db = paths.repo_dir.join(&base_ptr.filename);
    // A newer binary writes pointer and meta together; this binary must
    // refuse the generation instead of serving it as ready.
    {
        let rw = rusqlite::Connection::open(&base_db).unwrap();
        set_meta(&rw, "schema_version", "code-index:999").unwrap();
    }
    let ptr_path = paths.repo_dir.join("CURRENT");
    let text = std::fs::read_to_string(&ptr_path).unwrap();
    std::fs::write(
        &ptr_path,
        text.replace(wefton_code_index::schema::SCHEMA_VERSION, "code-index:999"),
    )
    .unwrap();
    assert!(
        GenerationReader::open_base(&paths).is_err(),
        "future schema_version with agreeing pointer and meta must be refused"
    );
}

#[test]
fn same_commit_republish_preserves_live_db_across_kill_before_pointer_swap() {
    let c1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    if let Ok(data_raw) = std::env::var("WEFTON_CI02_SAME_COMMIT_DATA") {
        let paths = RepoIndexPaths::new(std::path::Path::new(&data_raw), "repo-same").unwrap();
        let _lock = RepoLock::acquire(&paths, "same_commit_republish_child").unwrap();
        let mut spec2 = PublishSpec::base("repo-same", c1);
        spec2.grammar_version = "grammars:v2:2".into();
        spec2.published_at_ms = Some(5_005_000);
        let mut kill_hook = WaitForKillAtStage {
            target: PublishStage::AfterRenameDb,
        };
        let _ = GenerationPublisher::publish_with_hook(&paths, &spec2, |_| Ok(()), &mut kill_hook);
        panic!("child must be SIGKILLed at AfterRenameDb");
    }

    let scratch = ScratchDir::new("ci02-same-commit");
    let data_dir = scratch.path.join("data");
    let paths = RepoIndexPaths::new(&data_dir, "repo-same").unwrap();

    let mut spec1 = PublishSpec::base("repo-same", c1);
    spec1.grammar_version = "grammars:v1:1".into();
    spec1.published_at_ms = Some(5_000_000);
    let ptr1 = GenerationPublisher::publish(&paths, &spec1, |_| Ok(())).unwrap();

    // Republish SAME commit in a real child process and SIGKILL right after renaming DB,
    // BEFORE swapping CURRENT pointer.
    spawn_and_sigkill_at_stage(
        "publish_atomic::same_commit_republish_preserves_live_db_across_kill_before_pointer_swap",
        &[(
            "WEFTON_CI02_SAME_COMMIT_DATA",
            data_dir.to_string_lossy().into_owned(),
        )],
        PublishStage::AfterRenameDb,
    );

    // Live generation pointed to by CURRENT must remain intact and open cleanly with v1 meta!
    let opened = GenerationReader::open_base(&paths).expect(
        "live generation must not be clobbered by same-commit republish SIGKILLed before pointer swap",
    );
    assert_eq!(opened.pointer.filename, ptr1.filename);
    assert_eq!(opened.pointer.grammar_version, "grammars:v1:1");
    // Keep both the SQLite reader and a pointer handle open through replacement.
    let old_pointer = fs::File::open(paths.base_pointer_path()).unwrap();

    // Clean same-commit republish succeeds with a distinct filename.
    let mut spec2 = PublishSpec::base("repo-same", c1);
    spec2.grammar_version = "grammars:v2:2".into();
    spec2.published_at_ms = Some(5_005_000);
    let ptr2 = GenerationPublisher::publish(&paths, &spec2, |_| Ok(())).unwrap();
    assert_ne!(
        ptr2.filename, ptr1.filename,
        "same-commit republish must use a fresh filename rather than overwriting live DB in place"
    );
    let old_json = serde_json::from_reader(old_pointer).unwrap();
    assert_eq!(GenerationPointer::from_json(&old_json).unwrap(), ptr1);
    assert_eq!(
        wefton_code_index::schema::get_meta(&opened.conn, "grammar_version").unwrap(),
        Some(spec1.grammar_version)
    );
    let opened2 = GenerationReader::open_base(&paths).expect("open republished generation");
    assert_eq!(opened2.pointer.grammar_version, "grammars:v2:2");
}

#[cfg(target_os = "linux")]
#[test]
fn real_sigkill_preserves_old_generation_and_recovers_stale_lock() {
    // Helper mode when spawned as child process for real SIGKILL testing.
    if let Ok(hold_dir) = std::env::var("WEFTON_CI02_HOLD_LOCK_DATA") {
        let paths = RepoIndexPaths::new(std::path::Path::new(&hold_dir), "repo-kill").unwrap();
        let _lock = RepoLock::acquire(&paths, "sigkill_child_build").unwrap();
        // Simulate mid-build temp DB and rollback journal files left on disk at SIGKILL.
        fs::write(paths.repo_dir.join(".tmp-killed-1.db"), b"partial").unwrap();
        fs::write(paths.repo_dir.join(".tmp-killed-1.db-journal"), b"journal").unwrap();
        println!("LOCK_READY");
        crate::support::wait_for_parent();
        return;
    }

    let scratch = ScratchDir::new("ci02-sigkill");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/lib.rs",
        b"pub fn alive_v1() -> u32 { 1 }\n",
    );
    let c1 = commit_all(&repo_root, "v1");

    let req1 = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-kill".into(),
        repo_root: repo_root.clone(),
        rev: c1.clone(),
        exclusions: ExclusionConfig::default(),
        published_at_ms: Some(6_000_000),
    };
    build_base_index(&req1, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("initial build");

    // Spawn a real child process holding the repo lock + temp files, then SIGKILL it.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "publish_atomic::real_sigkill_preserves_old_generation_and_recovers_stale_lock",
            "--exact",
            "--nocapture",
        ])
        .env("WEFTON_CI02_HOLD_LOCK_DATA", &data_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn lock holder child");
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "child exited before LOCK_READY");
        if line.contains("LOCK_READY") {
            break;
        }
    }
    child.kill().expect("SIGKILL child");
    let st = child.wait().expect("reap killed child");
    assert!(!st.success(), "child must terminate via SIGKILL");

    let paths = RepoIndexPaths::new(&data_dir, "repo-kill").unwrap();
    // 1. Old generation keeps serving cleanly after SIGKILL.
    let opened = GenerationReader::open_base(&paths).expect("old gen serves after SIGKILL");
    assert_eq!(opened.pointer.commit, c1);
    drop(opened);

    // 2. `index status` names the interrupted build reason while lock is stale.
    let status = wefton_code_index::builder::read_index_status(&paths);
    let status_json = status.to_json().to_string();
    assert!(
        status_json.contains("interrupted") || status_json.contains("stale"),
        "index status must report interrupted build after SIGKILL; got: {status_json}"
    );

    // 3. Next build automatically recovers the dead PID's stale lock and cleans `.tmp-*`!
    write_file(
        &repo_root,
        "src/lib.rs",
        b"pub fn alive_v2() -> u32 { 2 }\n",
    );
    let c2 = commit_all(&repo_root, "v2");
    let req2 = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-kill".into(),
        repo_root: repo_root.clone(),
        rev: c2.clone(),
        exclusions: ExclusionConfig::default(),
        published_at_ms: Some(6_005_000),
    };
    let rep2 = build_base_index(&req2, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("next build must recover stale lock after SIGKILL");
    assert_eq!(rep2.pointer.commit, c2);

    // 4. Verify passes with zero sidecars / zero leftover `.tmp-*` journal files.
    let ver = wefton_code_index::overlay::verify_index(&paths).expect("verify after recovery");
    assert!(ver.ok, "verify must pass after recovery: {:?}", ver.issues);
}

#[test]
fn status_reports_corrupt_required_metadata_and_verify_handles_wal_named_space() {
    let scratch = ScratchDir::new("ci02-wal-space-corrupt-meta");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(&repo_root, "src/lib.rs", b"pub fn base_fn() {}\n");
    let c1 = commit_all(&repo_root, "base");

    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-wal".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(7_000_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("base build");

    // Space named "a-wal" creates pointer `CURRENT-a-wal`, which is NOT a SQLite `-wal` sidecar!
    write_file(&repo_root, "src/ov.rs", b"pub fn ov_fn() {}\n");
    let c2 = commit_all(&repo_root, "ov");
    let backend = Fts5TrigramBackend::default();
    let extractor = NoGrammarsExtractor;
    wefton_code_index::overlay::build_space_overlay(
        &wefton_code_index::overlay::OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-wal".into(),
            space_id: "a-wal".into(),
            repo_root: repo_root.clone(),
            space_rev: c2,
            exclusions: ExclusionConfig::default(),
            bounds: wefton_code_index::bounds::IndexBounds::default(),
            published_at_ms: Some(7_001_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build a-wal overlay");

    let paths = RepoIndexPaths::new(&data_dir, "repo-wal").unwrap();
    let ver = wefton_code_index::overlay::verify_index(&paths).expect("verify a-wal");
    assert!(
        ver.ok && ver.sidecars_found.is_empty() && ver.overlay_commits.contains_key("a-wal"),
        "valid space `a-wal` must not be misclassified as a sidecar: {:?}",
        ver
    );

    // Corrupt `skip_counts_json` in base DB meta -> `read_index_status` must report state="bad".
    let ptr = GenerationPointer::read_file(&paths.base_pointer_path()).unwrap();
    let rw = rusqlite::Connection::open(paths.repo_dir.join(&ptr.filename)).unwrap();
    set_meta(&rw, "skip_counts_json", "{corrupt-json").unwrap();
    drop(rw);

    let st = wefton_code_index::builder::read_index_status(&paths);
    assert_eq!(
        st.state, "bad",
        "corrupt skip_counts_json must report bad status, not ready"
    );
}

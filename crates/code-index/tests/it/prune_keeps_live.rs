//! ACCEPTANCE: prune_keeps_live, grace window, reader lease, fail-closed on read errors.

use std::fs;

use wefton_code_index::generations::{
    DEFAULT_PRUNE_GRACE_MS, GenerationPublisher, PublishSpec, ReaderLease, RepoIndexPaths,
    prune_generations,
};

use crate::support::ScratchDir;

fn publish_at(paths: &RepoIndexPaths, commit: &str, ts_ms: u64) -> String {
    let mut spec = PublishSpec::base(&paths.repo_id, commit);
    spec.published_at_ms = Some(ts_ms);
    GenerationPublisher::publish(paths, &spec, |_| Ok(()))
        .expect("publish base generation")
        .filename
}

#[test]
fn prune_keeps_live_previous_grace_and_leased_generations() {
    let scratch = ScratchDir::new("ci02-prune");
    let paths = RepoIndexPaths::new(&scratch.path.join("data"), "repo-prune").unwrap();

    let base_t = 10_000_000u64;
    let g1 = publish_at(&paths, "1111111111111111111111111111111111111111", base_t);
    let g2 = publish_at(
        &paths,
        "2222222222222222222222222222222222222222",
        base_t + 1_000,
    );
    let g3 = publish_at(
        &paths,
        "3333333333333333333333333333333333333333",
        base_t + 2_000,
    );
    let g4_prev = publish_at(
        &paths,
        "4444444444444444444444444444444444444444",
        base_t + 3_000,
    );
    let g5_live = publish_at(
        &paths,
        "5555555555555555555555555555555555555555",
        base_t + 4_000,
    );

    // 1. Inside 10-minute grace window: every generation stays intact.
    let inside = prune_generations(&paths, base_t + 60_000, DEFAULT_PRUNE_GRACE_MS)
        .expect("prune inside grace");
    assert!(inside.removed.is_empty(), "nothing removed inside grace");
    assert_eq!(inside.kept.len(), 5);

    // 2. Hold an active OS shared reader lease on g2; advance clock past 10-minute grace.
    let lease_g2 = ReaderLease::acquire(&paths, &g2, 120_000).expect("acquire lease on g2");
    let after_grace = base_t + DEFAULT_PRUNE_GRACE_MS + 60_000;

    let rep = prune_generations(&paths, after_grace, DEFAULT_PRUNE_GRACE_MS)
        .expect("prune past grace with lease");
    assert!(rep.kept.contains(&g5_live), "live must be kept");
    assert!(rep.kept.contains(&g4_prev), "1 previous must be kept");
    assert!(rep.kept.contains(&g2), "leased generation must be kept");
    assert!(rep.removed.contains(&g1), "expired unleased g1 removed");
    assert!(rep.removed.contains(&g3), "expired unleased g3 removed");
    assert!(paths.repo_dir.join(&g5_live).exists());
    assert!(paths.repo_dir.join(&g4_prev).exists());
    assert!(paths.repo_dir.join(&g2).exists());
    assert!(!paths.repo_dir.join(&g1).exists());
    assert!(!paths.repo_dir.join(&g3).exists());

    // 3. Release lease on g2; next prune past grace removes g2 while keeping live + 1 previous.
    drop(lease_g2);
    let rep2 = prune_generations(&paths, after_grace, DEFAULT_PRUNE_GRACE_MS)
        .expect("prune after lease drop");
    assert_eq!(rep2.removed, vec![g2]);
    assert_eq!(rep2.kept.len(), 2);
}

#[test]
fn prune_leaves_every_generation_intact_when_evidence_read_fails() {
    let scratch = ScratchDir::new("ci02-prune-failclosed");
    let paths = RepoIndexPaths::new(&scratch.path.join("data"), "repo-failclosed").unwrap();

    let base_t = 1_000_000u64;
    let g1 = publish_at(&paths, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", base_t);
    let g2 = publish_at(
        &paths,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        base_t + 1_000,
    );
    let g3 = publish_at(
        &paths,
        "cccccccccccccccccccccccccccccccccccccccc",
        base_t + 2_000,
    );

    // Corrupt a reader lease file -> prune must error AND delete ZERO generations.
    fs::create_dir_all(paths.leases_dir()).unwrap();
    let bad_lease = paths.leases_dir().join("lease-corrupt.json");
    fs::write(&bad_lease, b"{broken").unwrap();

    let after_grace = base_t + DEFAULT_PRUNE_GRACE_MS + 120_000;
    let err = prune_generations(&paths, after_grace, DEFAULT_PRUNE_GRACE_MS)
        .expect_err("corrupt lease evidence must fail prune");
    assert!(
        err.message.contains("corrupt") || err.message.contains("損毀"),
        "unexpected error: {}",
        err.message
    );
    assert!(paths.repo_dir.join(&g1).exists(), "g1 must remain intact");
    assert!(paths.repo_dir.join(&g2).exists(), "g2 must remain intact");
    assert!(paths.repo_dir.join(&g3).exists(), "g3 must remain intact");

    // Corrupt CURRENT pointer -> prune must also fail closed and delete ZERO files.
    fs::remove_file(&bad_lease).unwrap();
    fs::write(paths.base_pointer_path(), b"not-json").unwrap();
    let _ = prune_generations(&paths, after_grace, DEFAULT_PRUNE_GRACE_MS)
        .expect_err("corrupt CURRENT must fail prune");
    assert!(paths.repo_dir.join(&g1).exists());
    assert!(paths.repo_dir.join(&g2).exists());
    assert!(paths.repo_dir.join(&g3).exists());
}

#[test]
fn prune_refuses_mismatched_pointer_kind_and_respects_repo_lock() {
    let scratch = ScratchDir::new("ci02-prune-lock-kind");
    let paths = RepoIndexPaths::new(&scratch.path.join("data"), "repo-prune-guard").unwrap();

    let base_t = 2_000_000u64;
    let g1 = publish_at(&paths, "1111111111111111111111111111111111111111", base_t);
    let g2 = publish_at(
        &paths,
        "2222222222222222222222222222222222222222",
        base_t + 1_000,
    );
    let g3 = publish_at(
        &paths,
        "3333333333333333333333333333333333333333",
        base_t + 2_000,
    );
    let after_grace = base_t + DEFAULT_PRUNE_GRACE_MS + 60_000;

    // 1. Prune must acquire RepoLock and refuse while a build lock is held.
    let lock = wefton_code_index::generations::RepoLock::acquire(&paths, "active_build")
        .expect("hold lock");
    let err = prune_generations(&paths, after_grace, DEFAULT_PRUNE_GRACE_MS)
        .expect_err("prune must refuse while RepoLock is held");
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::Conflict);
    assert!(paths.repo_dir.join(&g1).exists());
    drop(lock);

    // 2. Putting a valid overlay pointer inside `CURRENT` must fail closed and delete ZERO base DBs.
    let mut ov_spec = PublishSpec::overlay(
        "repo-prune-guard",
        "sp1",
        "4444444444444444444444444444444444444444",
        "3333333333333333333333333333333333333333",
    );
    ov_spec.published_at_ms = Some(base_t + 3_000);
    let ov_ptr = GenerationPublisher::publish(&paths, &ov_spec, |_| Ok(())).unwrap();
    fs::write(paths.base_pointer_path(), ov_ptr.to_json().to_string()).unwrap();

    let err2 = prune_generations(&paths, after_grace, DEFAULT_PRUNE_GRACE_MS)
        .expect_err("overlay pointer in CURRENT must fail prune closed");
    let _ = err2;
    assert!(
        paths.repo_dir.join(&g1).exists(),
        "g1 must survive failed prune"
    );
    assert!(
        paths.repo_dir.join(&g2).exists(),
        "g2 must survive failed prune"
    );
    assert!(
        paths.repo_dir.join(&g3).exists(),
        "g3 must survive failed prune"
    );
}

#[test]
fn prune_protects_real_open_reader_and_previous_published_over_orphan() {
    let scratch = ScratchDir::new("ci02-prune-real-reader");
    let paths = RepoIndexPaths::new(&scratch.path.join("data"), "repo-real-reader").unwrap();

    let base_t = 3_000_000u64;
    let g1 = publish_at(&paths, "1111111111111111111111111111111111111111", base_t);
    // Open g1 through the REAL production reader (must acquire a live reader lease automatically!).
    let live_reader_on_g1 =
        wefton_code_index::generations::GenerationReader::open_base(&paths).expect("open g1");

    let g2_prev = publish_at(
        &paths,
        "2222222222222222222222222222222222222222",
        base_t + 1_000,
    );
    let g3_live = publish_at(
        &paths,
        "3333333333333333333333333333333333333333",
        base_t + 2_000,
    );

    // Plant an unreferenced orphan DB with a NEWER created_at_ms (simulating a crash after rename
    // before pointer swap): it MUST NOT displace the actual previous published generation `g2_prev`!
    let orphan_name = "base-9999999999999999999999999999999999999999.db";
    let orphan_path = paths.repo_dir.join(orphan_name);
    fs::copy(paths.repo_dir.join(&g3_live), &orphan_path).unwrap();
    {
        let rw = rusqlite::Connection::open(&orphan_path).unwrap();
        wefton_code_index::schema::set_meta(
            &rw,
            "commit_oid",
            "9999999999999999999999999999999999999999",
        )
        .unwrap();
        wefton_code_index::schema::set_meta(&rw, "created_at_ms", &(base_t + 9_000).to_string())
            .unwrap();
    }

    // Move past the orphan's fixture timestamp. The OS lease is held until drop.
    let after_orphan = base_t + 10_000;
    let rep = prune_generations(&paths, after_orphan, 0).expect("prune with active reader");
    assert!(
        rep.kept.contains(&g1) && paths.repo_dir.join(&g1).exists(),
        "real open GenerationReader must protect g1 from prune: {rep:?}"
    );
    assert!(
        rep.kept.contains(&g2_prev) && paths.repo_dir.join(&g2_prev).exists(),
        "real previous published generation g2_prev must not be displaced by orphan: {rep:?}"
    );
    assert!(
        rep.kept.contains(&g3_live) && paths.repo_dir.join(&g3_live).exists(),
        "live g3 must be kept"
    );
    assert!(
        rep.removed.contains(&orphan_name.to_owned()) && !orphan_path.exists(),
        "unreferenced orphan DB must be pruned: {rep:?}"
    );

    // Drop the real reader -> next prune reclaims g1 while keeping live g3 and previous g2.
    drop(live_reader_on_g1);
    let rep2 = prune_generations(&paths, after_orphan, 0).expect("prune after reader drop");
    assert_eq!(rep2.removed, vec![g1]);
    assert!(paths.repo_dir.join(&g2_prev).exists());
    assert!(paths.repo_dir.join(&g3_live).exists());
}

#[test]
fn two_process_reader_holds_shared_lease_while_prune_skips_held_generation() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};

    // Child process helper: open base generation via real GenerationReader, hold it until stdin closes.
    if let Ok(data_dir_str) = std::env::var("WEFTON_CI02_READER_HOLD_DATA") {
        let paths =
            RepoIndexPaths::new(std::path::Path::new(&data_dir_str), "repo-2proc-lease").unwrap();
        let opened =
            wefton_code_index::generations::GenerationReader::open_base(&paths).expect("open base");
        println!("READER_HOLDING:{}", opened.pointer.filename);
        let _ = std::io::stdout().flush();
        let mut sink = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut sink);
        // Verify the held generation is still intact and queryable before release.
        let count: i64 = opened
            .conn
            .query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0))
            .expect("query held generation");
        assert!(count > 0);
        assert!(
            opened.db_path.is_file(),
            "held generation DB must still exist on disk while reader holds shared lease"
        );
        return;
    }

    let scratch = ScratchDir::new("ci02-2proc-lease");
    let data_dir = scratch.path.join("data");
    let paths = RepoIndexPaths::new(&data_dir, "repo-2proc-lease").unwrap();

    let base_t = 4_000_000u64;
    let g1 = publish_at(&paths, "1111111111111111111111111111111111111111", base_t);

    // Spawn real separate process holding GenerationReader on g1.
    let mut reader_proc = Command::new(std::env::current_exe().unwrap())
        .args([
            "prune_keeps_live::two_process_reader_holds_shared_lease_while_prune_skips_held_generation",
            "--exact",
            "--nocapture",
        ])
        .env("WEFTON_CI02_READER_HOLD_DATA", &data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn reader child");
    let mut child_out = BufReader::new(reader_proc.stdout.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        let n = child_out.read_line(&mut line).unwrap();
        assert!(n > 0, "reader child exited before READER_HOLDING");
        if line.contains(&format!("READER_HOLDING:{g1}")) {
            break;
        }
    }

    // Publish two newer generations so g1 is neither live nor previous.
    let g2 = publish_at(
        &paths,
        "2222222222222222222222222222222222222222",
        base_t + 1_000,
    );
    let g3 = publish_at(
        &paths,
        "3333333333333333333333333333333333333333",
        base_t + 2_000,
    );

    // Run prune well past any wall-clock TTL and with 0ms grace: OS shared lock held by child MUST protect g1!
    let far_future = u64::MAX;
    let rep = prune_generations(&paths, far_future, 0).expect("prune while child reader holds g1");
    assert!(
        rep.kept.contains(&g1) && paths.repo_dir.join(&g1).is_file(),
        "held generation g1 must survive prune across two real processes; report={rep:?}"
    );
    assert!(
        !rep.removed.contains(&g1),
        "g1 must not appear in removed while reader holds shared lock: {rep:?}"
    );

    // Release child reader -> child verifies DB intact and exits cleanly.
    drop(reader_proc.stdin.take());
    let st = reader_proc.wait().expect("wait reader child");
    assert!(st.success(), "reader child failed: {st:?}");

    // Now prune acquires exclusive try_lock on g1's lease and reclaims g1 cleanly.
    let rep2 = prune_generations(&paths, far_future, 0).expect("prune after child reader exits");
    assert_eq!(rep2.removed, vec![g1]);
    assert!(paths.repo_dir.join(&g2).is_file());
    assert!(paths.repo_dir.join(&g3).is_file());
}

use super::*;

// Each sweep pass interrupts one SQLite write, then retries the command and
// runs every recovery invariant. The default run samples every eighth write
// across the whole write sequence; every pass still runs the full retry,
// recovery and verification. Set WEFTON_TEST_LONG=1 for the exhaustive
// sweep of every write (also selects the long seeded promote run).
pub(crate) fn sweep_stride() -> usize {
    if std::env::var_os("WEFTON_TEST_LONG").is_some() {
        1
    } else {
        8
    }
}

pub(crate) fn sweep<F>(
    seed: impl Fn() -> F,
    paths: impl Fn(&F) -> (&Path, &str),
    command: impl Fn(&F) -> ResultRow,
    verify: impl Fn(&F, &Value),
) {
    sweep_result(seed, paths, command, verify);
}
pub(crate) fn sweep_result<F>(
    seed: impl Fn() -> F,
    paths: impl Fn(&F) -> (&Path, &str),
    command: impl Fn(&F) -> ResultRow,
    verify: impl Fn(&F, &Value),
) -> F {
    sweep_with_reset(seed, paths, command, verify, |_, _| false)
}

/// Expensive immutable fixtures (Git history and a landed batch) can be
/// reused. Reset only disposable project rows. Callers with consumed review
/// copies or deterministic audit keys instead ask for a fresh fixture.
pub(crate) fn sweep_with_reset<F>(
    seed: impl Fn() -> F,
    paths: impl Fn(&F) -> (&Path, &str),
    command: impl Fn(&F) -> ResultRow,
    verify: impl Fn(&F, &Value),
    reset: impl Fn(&mut F, &Connection) -> bool,
) -> F {
    sweep_stages(seed, paths, command, verify, reset, |_, _| false)
}
pub(crate) fn sweep_stages<F>(
    seed: impl Fn() -> F,
    paths: impl Fn(&F) -> (&Path, &str),
    command: impl Fn(&F) -> ResultRow,
    verify: impl Fn(&F, &Value),
    reset: impl Fn(&mut F, &Connection) -> bool,
    checkpoint: impl Fn(&F, &Connection) -> bool,
) -> F {
    sweep_range(seed, paths, command, verify, reset, checkpoint, 1..=128)
}

/// Each lane owns an independent SQLite store and Git repository. Interleave
/// ordinals so even a large transaction can be swept within the test budget.
pub(crate) fn parallel<F>(
    lanes: usize,
    seed: impl Fn() -> F + Sync,
    paths: impl Fn(&F) -> (&Path, &str) + Sync,
    command: impl Fn(&F) -> ResultRow + Sync,
    verify: impl Fn(&F, &Value) + Sync,
    reset: impl Fn(&mut F, &Connection) -> bool + Sync,
) {
    std::thread::scope(|scope| {
        let lane = |offset| {
            sweep_range(
                &seed,
                &paths,
                &command,
                &verify,
                &reset,
                |_, _| false,
                (1 + offset..=512).step_by(lanes),
            );
        };
        let mut workers = Vec::new();
        for offset in 0..lanes {
            let run = lane;
            workers.push(scope.spawn(move || run(offset)));
        }
        for worker in workers {
            worker.join().unwrap();
        }
    });
}

fn sweep_range<F>(
    seed: impl Fn() -> F,
    paths: impl Fn(&F) -> (&Path, &str),
    command: impl Fn(&F) -> ResultRow,
    verify: impl Fn(&F, &Value),
    reset: impl Fn(&mut F, &Connection) -> bool,
    checkpoint: impl Fn(&F, &Connection) -> bool,
    ordinals: impl Iterator<Item = usize>,
) -> F {
    let mut f = seed();
    let (dir, project) = paths(&f);
    let mut db = database(dir, project);
    let mut first_ordinal = None;
    let mut interrupted = Vec::new();
    for at in ordinals.step_by(sweep_stride()) {
        first_ordinal.get_or_insert(at);
        let (dir, project) = paths(&f);
        db.execute_batch(
            "CREATE TEMP TABLE original_rows AS SELECT * FROM records;
            CREATE TEMP TABLE original_pending AS SELECT * FROM pending_sources;",
        )
        .unwrap();
        // Restoring only SQLite grows the external audit relay on each
        // pass and makes later failures depend on replaying earlier logs.
        let audit = dir.join("audit.log");
        let length = audit.metadata().map_or(0, |m| m.len());
        let before = snapshot(&db);
        inject(&db, at);
        let first = command(&f);
        db.execute_batch("DROP TRIGGER r6_i; DROP TRIGGER r6_u; DROP TRIGGER r6_d; DROP TRIGGER r6_s; DROP TRIGGER r6_relay; DROP TABLE r6;").unwrap();
        let end = first.is_ok();
        let result = first.unwrap_or_else(|error| {
            let after = snapshot(&db);
            assert!(
                before == after || checkpoint(&f, &db),
                "partial result at write {at} {error}"
            );
            command(&f).unwrap_or_else(|e| panic!("write {at} {error}, retry {e}"))
        });
        recover(dir, project);
        verify(&f, &result);
        if end {
            assert!(at > 1, "no write observed");
            assert_eq!(
                interrupted.first(),
                first_ordinal.as_ref(),
                "the first swept write must be interrupted"
            );
            return f;
        }
        interrupted.push(at);
        if reset(&mut f, &db) {
            if audit.exists() {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(audit)
                    .unwrap()
                    .set_len(length)
                    .unwrap();
            }
        } else {
            f = seed();
            let (dir, project) = paths(&f);
            db = database(dir, project);
        }
    }
    panic!("unbounded command")
}
pub(crate) fn restore<F>(_: &mut F, db: &Connection) -> bool {
    db.execute_batch(
        "BEGIN IMMEDIATE; DELETE FROM pending_sources; DELETE FROM records;
        INSERT INTO records SELECT * FROM original_rows;
        INSERT INTO pending_sources SELECT * FROM original_pending;
        DROP TABLE original_rows; DROP TABLE original_pending; COMMIT;",
    )
    .unwrap();
    true
}

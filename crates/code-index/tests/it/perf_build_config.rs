//! Build-connection configuration for fast generation builds (PERF).
use crate::support::ScratchDir;

#[test]
fn perf_build_connection_uses_a_large_page_cache() {
    let scratch = ScratchDir::new("perf-cache");
    let db = scratch.path.join("gen.db");
    let conn = wefton_code_index::schema::create_generation_db(&db).expect("create db");
    let cache_kb: i64 = conn
        .query_row("PRAGMA cache_size", [], |row| row.get(0))
        .expect("read cache_size");
    // Bulk FTS5 trigram inserts thrash the 2 MiB default (8 GiB of I/O for a
    // 58 MiB tree); the build connection keeps 128 MiB of pages.
    assert_eq!(cache_kb, -131072, "build cache size");
}

#[test]
fn perf_seeded_connection_uses_a_large_page_cache() {
    let scratch = ScratchDir::new("perf-cache-seed");
    let seed = scratch.path.join("seed.db");
    wefton_code_index::schema::create_generation_db(&seed).expect("create seed");
    let temp = scratch.path.join("gen.db");
    let conn =
        wefton_code_index::schema::open_seeded_generation_db(&seed, &temp).expect("open seed");
    let cache_kb: i64 = conn
        .query_row("PRAGMA cache_size", [], |row| row.get(0))
        .expect("read cache_size");
    assert_eq!(cache_kb, -131072, "seeded build cache size");
}

#[test]
fn perf_empty_schema_overhead_is_a_verified_constant() {
    let scratch = ScratchDir::new("perf-empty-schema");
    let db = scratch.path.join("empty.db");
    let conn = wefton_code_index::schema::create_generation_db(&db).expect("create db");
    wefton_code_index::schema::finalize_generation_db(conn).expect("finalize");
    let measured = std::fs::metadata(&db).expect("stat").len();
    assert_eq!(
        measured,
        wefton_code_index::schema::EMPTY_SCHEMA_DB_BYTES,
        "schema overhead constant must match a fresh empty database"
    );
}

#[test]
fn perf_build_connection_skips_temp_journal_sync() {
    let scratch = ScratchDir::new("perf-nosync");
    let db = scratch.path.join("gen.db");
    let conn = wefton_code_index::schema::create_generation_db(&db).expect("create db");
    let sync: i64 = conn
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .expect("read synchronous");
    // The build database is a temp file published by atomic rename; the
    // final sync before the rename is the only one that matters.
    assert_eq!(sync, 0, "build synchronous OFF");
}

#[test]
fn perf_seeded_connection_skips_temp_journal_sync() {
    let scratch = ScratchDir::new("perf-nosync-seed");
    let seed = scratch.path.join("seed.db");
    wefton_code_index::schema::create_generation_db(&seed).expect("create seed");
    let temp = scratch.path.join("gen.db");
    let conn =
        wefton_code_index::schema::open_seeded_generation_db(&seed, &temp).expect("open seed");
    let sync: i64 = conn
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .expect("read synchronous");
    assert_eq!(sync, 0, "seeded build synchronous OFF");
}

#[test]
fn immutable_open_accepts_canonical_path_with_unicode_and_spaces() {
    let scratch = ScratchDir::new("immutable-path");
    let db = scratch.path.join("index 備份 space.db");
    let conn = wefton_code_index::schema::create_generation_db(&db).expect("create db");
    wefton_code_index::schema::finalize_generation_db(conn).expect("finalize");
    let canonical = db.canonicalize().expect("canonical path");
    let read =
        wefton_code_index::schema::open_immutable_readonly(&canonical).expect("open immutable");
    let one: i64 = read.query_row("SELECT 1", [], |row| row.get(0)).unwrap();
    assert_eq!(one, 1);
}

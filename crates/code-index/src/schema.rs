//! SQLite schema and connection modes for immutable code-index generations.

use std::path::Path;

use rusqlite::{Connection, OpenFlags, params};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::{bilingual_error, private_fs};

/// Top-level code-index SQLite schema version.
pub const SCHEMA_VERSION: &str = "code-index:4";

/// Layer I1 text-search schema part version (matches `wefton-library` keyword pattern).
pub const TEXT_SCHEMA_PART: &str = "code-text-fts5-trigram:1";

/// Grammar-set version string when tree-sitter grammars are disabled (`NoGrammarsExtractor`).
pub const GRAMMAR_VERSION_NONE: &str = "grammars:none:0";

/// Grammar-set version string for the compiled V1 8-language tree-sitter adapter.
pub const GRAMMAR_VERSION_V1: &str = "grammars:ts-0.27.3:v1-8lang:2";

/// Generation kind stored in `meta.generation_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationKind {
    Base,
    Overlay,
}

impl GenerationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Overlay => "overlay",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "base" => Some(Self::Base),
            "overlay" => Some(Self::Overlay),
            _ => None,
        }
    }
}

const DDL: &str = r#"
PRAGMA temp_store = MEMORY;
PRAGMA foreign_keys = OFF;

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE files (
    file_id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    blob_id TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    language TEXT,
    layer TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    line_count INTEGER NOT NULL,
    is_tombstone INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE definitions (
    symbol_id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    kind TEXT NOT NULL,
    scope TEXT NOT NULL,
    line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    col INTEGER NOT NULL
);

CREATE TABLE ref_sites (
    ref_id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'call',
    scope TEXT NOT NULL,
    caller_symbol_id INTEGER,
    line INTEGER NOT NULL,
    col INTEGER NOT NULL
);

-- One path and object ID per file, including long paths in deep workspaces.
-- Keep the join in one place so graph, search and incremental reads agree.
CREATE VIEW symbols AS SELECT d.*, f.path, f.blob_id
    FROM definitions d JOIN files f USING(file_id);
CREATE VIEW refs AS SELECT r.*, f.path, f.blob_id
    FROM ref_sites r JOIN files f USING(file_id);

CREATE TABLE edges (
    edge_id INTEGER PRIMARY KEY,
    ref_id INTEGER NOT NULL,
    from_symbol_id INTEGER,
    to_symbol_id INTEGER NOT NULL,
    kind TEXT NOT NULL DEFAULT 'call',
    rung TEXT NOT NULL,
    confidence TEXT NOT NULL
);

CREATE VIRTUAL TABLE trigrams USING fts5(
    body,
    content='',
    contentless_delete=1,
    tokenize='trigram',
    detail=none
);

CREATE TABLE idents (
    token TEXT NOT NULL,
    file_id INTEGER NOT NULL,
    line INTEGER NOT NULL,
    PRIMARY KEY (token, file_id)
) WITHOUT ROWID;

CREATE TABLE vectors (
    chunk_id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL,
    symbol_id INTEGER,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    dims INTEGER NOT NULL,
    scale REAL NOT NULL,
    embedding BLOB NOT NULL
);

CREATE INDEX idx_files_blob_id ON files(blob_id);
CREATE INDEX idx_symbols_name ON definitions(name);
CREATE INDEX idx_symbols_qualified_name ON definitions(qualified_name);
CREATE INDEX idx_symbols_file ON definitions(file_id);
CREATE INDEX idx_refs_name ON ref_sites(name);
CREATE INDEX idx_edges_from_symbol_kind ON edges(from_symbol_id, kind);
CREATE INDEX idx_edges_to_symbol_kind ON edges(to_symbol_id, kind);
"#;

/// Map a `rusqlite::Error` into a bilingual `WeftonError`.
pub fn sqlite_err(reason: &str, err: rusqlite::Error) -> WeftonError {
    bilingual_error(
        ErrorCode::IoError,
        reason,
        &format!("code index sqlite error: {err}"),
        &format!("程式碼索引 SQLite 錯誤：{err}"),
    )
}

/// Create and initialize a brand-new temporary SQLite generation database using rollback journal mode.
pub fn create_generation_db(temp_path: &Path) -> Result<Connection, WeftonError> {
    // SQLite's default creation mode can grant group and other read access.
    private_fs::create_file(temp_path).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_db_create_failed",
            &format!("cannot create index database: {e}"),
            &format!("無法建立索引資料庫：{e}"),
        )
    })?;
    let conn = Connection::open_with_flags(
        temp_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| sqlite_err("index_db_create_failed", e))?;
    // Build pragmas before any write (DDL autocommits would fsync under FULL).
    // synchronous OFF is safe here: this database is a temp file published by
    // atomic rename, and the publisher fsyncs it before the rename; a crash
    // only discards the temp and the build retries. Readers are unaffected
    // (immutable opens, own connections).
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;\
         PRAGMA synchronous = OFF;\
         PRAGMA temp_store = MEMORY;\
         PRAGMA foreign_keys = OFF;\
         PRAGMA cache_size = -131072;",
    )
    .map_err(|e| sqlite_err("index_db_pragma_failed", e))?;
    create_tables(&conn)?;
    Ok(conn)
}

/// Create the tables of a generation in an open database.
pub(crate) fn create_tables(conn: &Connection) -> Result<(), WeftonError> {
    conn.execute_batch(DDL)
        .map_err(|e| sqlite_err("index_schema_init_failed", e))
}

/// Clone an existing immutable generation database into `temp_path` and open it read-write
/// in rollback journal mode for in-place incremental delta patching.
pub fn open_seeded_generation_db(
    seed_src: &Path,
    temp_path: &Path,
) -> Result<Connection, WeftonError> {
    // Copy only the contents. Older generations can have wider permissions.
    let copy_seed = || {
        let mut source = std::fs::File::open(seed_src)?;
        let mut dest = private_fs::create_file(temp_path)?;
        std::io::copy(&mut source, &mut dest)
    };
    copy_seed().map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_seed_copy_failed",
            &format!("cannot copy previous generation for incremental update: {e}"),
            &format!("無法複製前一世代進行增量更新：{e}"),
        )
    })?;
    let conn = Connection::open_with_flags(
        temp_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| sqlite_err("index_db_open_seed_failed", e))?;
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;\
         PRAGMA synchronous = OFF;\
         PRAGMA temp_store = MEMORY;\
         PRAGMA foreign_keys = OFF;\
         PRAGMA cache_size = -131072;",
    )
    .map_err(|e| sqlite_err("index_seed_pragma_failed", e))?;
    Ok(conn)
}

/// Exact on-disk byte size of a finalized empty schema database (zero indexed rows),
/// verified by `perf_empty_schema_overhead_is_a_verified_constant` against a fresh build.
/// A constant: the schema, page size, and SQLite version are fixed per release, so every
/// build was re-measuring (48 fsyncs) the same number.
pub const EMPTY_SCHEMA_DB_BYTES: u64 = 94208;

/// Exact on-disk byte size of a finalized empty schema database (zero indexed rows).
/// Used as the fixed SQLite schema overhead baseline when enforcing the
/// base size cap without an artificial floor.
pub fn empty_schema_db_bytes() -> Result<u64, WeftonError> {
    Ok(EMPTY_SCHEMA_DB_BYTES)
}

/// Finalize a temporary database before atomic rename: ensure rollback journal mode is DELETE
/// and optimize FTS5 structures so no `-wal`/`-shm`/`-journal` sidecars exist.
pub fn finalize_generation_db(conn: Connection) -> Result<(), WeftonError> {
    conn.execute_batch(
        "INSERT INTO trigrams(trigrams) VALUES('optimize');\
         PRAGMA journal_mode = DELETE;\
         PRAGMA optimize;",
    )
    .map_err(|e| sqlite_err("index_db_finalize_failed", e))?;
    conn.close()
        .map_err(|(_, e)| sqlite_err("index_db_close_failed", e))?;
    Ok(())
}

/// Write a key/value pair into the `meta` table.
pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), WeftonError> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
        params![key, value],
    )
    .map_err(|e| sqlite_err("index_meta_write_failed", e))?;
    Ok(())
}

/// Read a key from the `meta` table.
pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>, WeftonError> {
    let mut stmt = conn
        .prepare("SELECT value FROM meta WHERE key = ?1")
        .map_err(|e| sqlite_err("index_meta_read_failed", e))?;
    let mut rows = stmt
        .query(params![key])
        .map_err(|e| sqlite_err("index_meta_read_failed", e))?;
    match rows
        .next()
        .map_err(|e| sqlite_err("index_meta_read_failed", e))?
    {
        Some(row) => row
            .get::<_, String>(0)
            .map(Some)
            .map_err(|e| sqlite_err("index_meta_read_failed", e)),
        None => Ok(None),
    }
}

/// Encode a filesystem path into an RFC-3986-safe SQLite `file:` URI with `mode=ro&immutable=1`.
/// Opening with `immutable=1` guarantees SQLite creates zero `-wal`, `-shm`, or `-journal` files
/// and succeeds even when the parent directory is strictly read-only.
pub fn immutable_readonly_uri(path: &Path) -> Result<String, WeftonError> {
    let raw = path.to_str().ok_or_else(|| {
        bilingual_error(
            ErrorCode::InvalidInput,
            "index_path_non_utf8",
            "index database path is not valid UTF-8",
            "索引資料庫路徑不是有效的 UTF-8",
        )
    })?;
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    // SQLite parses URI authorities before decoding: a Windows verbatim or
    // UNC prefix must stay escaped until SQLite has parsed the URI.
    let path_bytes = raw.as_bytes();
    #[cfg(not(windows))]
    if !raw.starts_with('/') {
        encoded.push('/');
    }
    for &byte in path_bytes {
        let unreserved = byte.is_ascii_alphanumeric() || b"-_.~:".contains(&byte);
        let slash = byte == b'/' && !cfg!(windows);
        if unreserved || slash {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded.push_str("?mode=ro&immutable=1");
    Ok(encoded)
}

/// Open a published generation strictly read-only + immutable (creates zero sidecar files).
pub fn open_immutable_readonly(path: &Path) -> Result<Connection, WeftonError> {
    let uri = immutable_readonly_uri(path)?;
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| sqlite_err("index_db_open_failed", e))
}

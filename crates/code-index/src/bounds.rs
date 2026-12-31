//! Resource bounds, degrade policy, RSS/wall guards, and isolated child parser re-exports.

use std::time::Instant;

use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
pub use crate::parser_child::{
    ChildParserRunner, IsolatedParserSession, run_parse_child_batch_stdio, run_parse_child_stdio,
};

/// Spec 3.1 / 4 resource limits with production defaults (overridable for boundary testing).
#[derive(Debug, Clone)]
pub struct IndexBounds {
    /// Maximum tracked files indexed before degrading with `degraded: file_cap`.
    pub max_files: usize,
    /// Text allowance relative to indexed bytes. File and graph rows are charged separately.
    pub max_base_ratio: f64,
    /// Absolute maximum base DB size in bytes (2 GiB).
    pub max_base_bytes: u64,
    /// Absolute maximum overlay DB size in bytes (256 MiB).
    pub max_overlay_bytes: u64,
    /// Maximum wall-clock time for a full build (10 minutes).
    pub max_full_build_ms: u64,
    /// Maximum wall-clock time for an incremental build (30 seconds).
    pub max_incremental_ms: u64,
    /// Maximum resident memory (1 GiB) before aborting a build and keeping the old generation live.
    pub max_rss_bytes: u64,
    /// Maximum CPU worker threads (half the logical cores, >= 1).
    pub max_workers: usize,
    /// Maximum query wall time without live scan (300 ms).
    pub max_query_ms: u64,
    /// Maximum query wall time with live scan (2,000 ms).
    pub max_query_live_ms: u64,
    /// Maximum per-file parser wall time (2 seconds).
    pub max_parser_file_ms: u64,
    /// Maximum bracket/brace nesting depth allowed before declaring pathological input (`parser_failed`).
    pub max_parser_nesting: usize,
    /// Virtual memory limit enforced on the isolated parser child (512 MiB to fit binary mappings + parser arenas).
    pub max_parser_child_mem_bytes: u64,
}

impl Default for IndexBounds {
    fn default() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        Self {
            max_files: 200_000,
            max_base_ratio: 3.5,
            max_base_bytes: 2 * 1024 * 1024 * 1024,
            max_overlay_bytes: 256 * 1024 * 1024,
            max_full_build_ms: 10 * 60 * 1000,
            max_incremental_ms: 30_000,
            max_rss_bytes: 1024 * 1024 * 1024,
            max_workers: (cores / 2).max(1),
            max_query_ms: 300,
            max_query_live_ms: 2_000,
            max_parser_file_ms: 2_000,
            max_parser_nesting: 512,
            max_parser_child_mem_bytes: 512 * 1024 * 1024,
        }
    }
}

/// Elapsed build time shared by population, delta patching and publication.
#[derive(Clone, Copy)]
pub(crate) enum BuildTimer<'a> {
    System(Instant),
    Manual(&'a std::sync::atomic::AtomicU64),
}

impl BuildTimer<'_> {
    pub fn elapsed_ms(self) -> u64 {
        match self {
            Self::System(started) => started.elapsed().as_millis() as u64,
            Self::Manual(ms) => ms.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

// Measured with 10,000 two-byte files and 44-byte paths in today's schema:
// 304 bytes/file including file rows, indexes, FTS and identifier rows.
const BASE_BYTES_PER_FILE: u64 = 608;

impl IndexBounds {
    /// Base DB text allowance: `min(3.5 x indexed_text_bytes, max_base_bytes)`.
    /// Applied to `(db_size - measured_empty_schema_db_bytes)` with zero artificial floor.
    pub fn effective_base_byte_cap(&self, indexed_text_bytes: u64) -> u64 {
        let ratio_cap = ((indexed_text_bytes as f64) * self.max_base_ratio).floor() as u64;
        ratio_cap.min(self.max_base_bytes)
    }

    /// Include the fixed storage needed by each indexed file, with no flat floor.
    pub fn effective_base_byte_cap_for_files(&self, indexed_text_bytes: u64, files: u64) -> u64 {
        self.effective_base_byte_cap(indexed_text_bytes)
            .saturating_add(files.saturating_mul(BASE_BYTES_PER_FILE))
            .min(self.max_base_bytes)
    }

    /// The text allowance covers FTS, identifiers and ordinary references. A
    /// resolved call also needs a reference site, an edge and two direction
    /// indexes. Fan-out and the number of definitions depend on the grammar,
    /// not file length. Allow 128 bytes per definition or edge for this work.
    /// Count the rows actually built, never raw tree bytes or an estimated
    /// language ratio. Even a dense graph cannot raise the absolute ceiling.
    pub fn effective_base_byte_cap_for_graph(
        &self,
        text: u64,
        files: u64,
        symbols: u64,
        edges: u64,
    ) -> u64 {
        self.effective_base_byte_cap_for_files(text, files)
            .saturating_add(symbols.saturating_add(edges).saturating_mul(128))
            .min(self.max_base_bytes)
    }

    /// Check wall-clock and RSS budgets; returns a named abort error if exceeded so the caller
    /// cleans up temp state and preserves the previous live generation.
    pub fn check_build_budget(
        &self,
        started: Instant,
        incremental: bool,
    ) -> Result<(), WeftonError> {
        self.check_budget(BuildTimer::System(started), incremental)
    }

    pub(crate) fn check_budget(
        &self,
        started: BuildTimer<'_>,
        incremental: bool,
    ) -> Result<(), WeftonError> {
        let wall_cap = if incremental {
            self.max_incremental_ms
        } else {
            self.max_full_build_ms
        };
        let elapsed_ms = started.elapsed_ms();
        if elapsed_ms > wall_cap {
            return Err(bilingual_error(
                ErrorCode::LimitExceeded,
                "index_wall_cap_exceeded",
                &format!("index build exceeded wall cap ({elapsed_ms} ms > {wall_cap} ms)"),
                &format!("索引建置超過時間上限（{elapsed_ms} ms > {wall_cap} ms）"),
            ));
        }
        if let Some(rss) = current_rss_bytes()
            && rss > self.max_rss_bytes
        {
            return Err(bilingual_error(
                ErrorCode::LimitExceeded,
                "index_rss_cap_exceeded",
                &format!(
                    "index build exceeded RSS cap ({rss} bytes > {} bytes)",
                    self.max_rss_bytes
                ),
                &format!(
                    "索引建置超過記憶體上限（{rss} 位元組 > {} 位元組）",
                    self.max_rss_bytes
                ),
            ));
        }
        Ok(())
    }
}

/// Read current process resident set size (`VmRSS`) in bytes from `/proc/self/status` on Linux.
pub fn current_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                return Some(kib.saturating_mul(1024));
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Inspect maximum delimiter nesting depth (`{`, `(`, `[`) to reject pathological inputs before parsing.
pub fn max_nesting_depth(bytes: &[u8]) -> usize {
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    for &b in bytes {
        match b {
            b'{' | b'(' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    max_depth = depth;
                }
            }
            b'}' | b')' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    max_depth
}

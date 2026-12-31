//! Resumable multi-stage query continuation cursors and bounded worktree traversal.

use sha2::{Digest, Sha256};
use std::sync::Arc;

use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;

/// Stages of a `find` query governed by one shared deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryStage {
    Discovery,
    Execution,
    Merge,
}

/// Keyset position inside one ordered source.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceResumeKey {
    pub rank: u8,
    pub path: String,
    pub line: u32,
    pub tie: String,
    pub skip: usize,
    /// Directory block stack or a bounded set of expansion seeds.
    pub frontier: Arc<str>,
    /// Rolling digest of visited graph identities in canonical order.
    pub visited: String,
}

/// The source is the leading component of the stable order for every command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Discovery,
    Base,
    Overlay,
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryContinuation {
    pub source: Source,
    pub after: Option<SourceResumeKey>,
}

pub(crate) fn invalid_cursor() -> WeftonError {
    bilingual_error(
        ErrorCode::InvalidInput,
        "find_invalid_cursor",
        "malformed, stale or mismatched pagination cursor",
        "分頁游標無效、過期或不符",
    )
}

pub(crate) fn narrow_query() -> WeftonError {
    bilingual_error(
        ErrorCode::InvalidInput,
        "find_frontier_too_large",
        "traversal frontier exceeds the continuation limit, narrow the query",
        "待遍歷的範圍超過分頁游標限制，請縮小查詢範圍",
    )
}

// Bind both the request snapshot and the entire position. This is an integrity
// checksum, independent of process state so CLI invocations can share pages.
pub(crate) fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    use std::fmt::Write;
    let mut out = String::with_capacity(24);
    for byte in &hash.finalize()[..12] {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('%', "%25").replace(':', "%3A")
}
fn unescape(s: &str) -> String {
    s.replace("%3A", ":").replace("%25", "%")
}

impl Source {
    pub fn start(self) -> QueryContinuation {
        QueryContinuation {
            source: self,
            after: None,
        }
    }
    pub fn after(self, key: SourceResumeKey) -> QueryContinuation {
        QueryContinuation {
            source: self,
            after: Some(key),
        }
    }
}

impl QueryContinuation {
    pub fn encode(&self, fp: &str) -> String {
        let src = self.source as u8;
        let body = match &self.after {
            None => src.to_string(),
            Some(k) => format!(
                "{src}:{}:{}:{}:{}:{}:{}:{}",
                k.rank,
                escape(&k.path),
                k.line,
                escape(&k.tie),
                k.skip,
                escape(&k.frontier),
                escape(&k.visited)
            ),
        };
        format!("v3:{}:{body}", digest(&[fp.as_bytes(), body.as_bytes()]))
    }

    pub fn decode(cursor: Option<&str>, fp: &str) -> Result<Self, WeftonError> {
        let Some(raw) = cursor else {
            return Ok(Source::Discovery.start());
        };
        if raw.len() > crate::query_live::MAX_BYTE_BUDGET {
            return Err(invalid_cursor());
        }
        let (tag, body) = raw
            .strip_prefix("v3:")
            .and_then(|s| s.split_once(':'))
            .ok_or_else(invalid_cursor)?;
        if digest(&[fp.as_bytes(), body.as_bytes()]) != tag {
            return Err(invalid_cursor());
        }
        let fields: Vec<_> = body.splitn(9, ':').collect();
        let source = match fields[0] {
            "0" => Source::Discovery,
            "1" => Source::Base,
            "2" => Source::Overlay,
            "3" => Source::Live,
            _ => return Err(invalid_cursor()),
        };
        match fields.as_slice() {
            [_] => Ok(source.start()),
            [_, rank, path, line, tie, skip, frontier, visited] if source != Source::Discovery => {
                Ok(source.after(SourceResumeKey {
                    rank: rank.parse().map_err(|_| invalid_cursor())?,
                    path: unescape(path),
                    line: line.parse().map_err(|_| invalid_cursor())?,
                    tie: unescape(tie),
                    skip: skip.parse().map_err(|_| invalid_cursor())?,
                    frontier: unescape(frontier).into(),
                    visited: unescape(visited),
                }))
            }
            _ => Err(invalid_cursor()),
        }
    }
}

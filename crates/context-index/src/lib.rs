pub mod error;
pub mod kind;
pub mod labels;
pub mod source;
pub mod source_set;

pub mod reference;
pub mod resolve;
pub mod summary;

pub mod coverage;

pub mod messages;

pub mod tokenise;

pub mod passage;

pub mod index;
pub mod index_codec;

pub mod bm25;

pub mod search;

pub mod snippet;

pub mod render;

pub mod bundle;

pub const TOKENISER_VERSION: u32 = 1;
pub const INDEX_FORMAT_VERSION: u8 = 1;
pub const MAX_SOURCE_BYTES: u64 = 16_777_216;
pub const MAX_SOURCES: usize = 65_536;
pub const MAX_LABELS: usize = 16;
pub const MAX_LABEL_KEY_BYTES: usize = 32;
pub const MAX_LABEL_VALUE_BYTES: usize = 128;
pub const MAX_KIND_NAME_BYTES: usize = 32;
pub const MAX_SUMMARY_BYTES: usize = 65_536;
pub const MAX_SUMMARY_REFS: usize = 256;
pub const TOKEN_CAP_CHARS: usize = 64;
pub const MAX_QUERY_TERMS: usize = 64;
pub const MAX_PASSAGES: usize = 16_777_216;

pub use bundle::{Bundle, BundleOptions, build_bundle};
pub use coverage::{
    CoverageReport, CoverageStatus, RefLocation, SourceCoverage, Uncovered, coverage,
};
pub use error::{
    BundleError, DecodeError, IndexError, RefError, SearchError, SetError, SourceError,
    SummaryError,
};
pub use index::{BuildOptions, Index, IndexedSource, Passage, Posting};
pub use kind::{OtherKind, SourceKind};
pub use labels::Labels;
pub use reference::{RefRange, Reference};
pub use resolve::{Bounds, Resolution, ResolvedBytes, Unit};
pub use search::{Hit, SearchOptions, SearchResult, SearchStatus, search};
pub use source::{Source, SourceId};
pub use source_set::{InsertOutcome, SourceSet};
pub use summary::Summary;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lang {
    En,
    ZhHant,
}

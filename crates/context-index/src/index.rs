use std::collections::BTreeMap;

use crate::passage::partition;
use crate::tokenise::tokenise;
use crate::{IndexError, Labels, MAX_PASSAGES, RefRange, SourceId, SourceKind, SourceSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildOptions {
    pub passage_max_bytes: u32,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            passage_max_bytes: 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedSource {
    pub id: SourceId,
    pub kind: SourceKind,
    pub labels: Labels,
    pub byte_len: u64,
    pub line_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Passage {
    pub source_index: u32,
    pub range: RefRange,
    pub first_byte: u64,
    pub last_byte: u64,
    pub token_len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Posting {
    pub passage: u32,
    pub tf: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub(crate) tokeniser_version: u32,
    pub(crate) passage_max_bytes: u32,
    pub(crate) sources: Vec<IndexedSource>,
    pub(crate) passages: Vec<Passage>,
    pub(crate) terms: BTreeMap<String, Vec<Posting>>,
    pub(crate) total_len: u64,
}

impl Index {
    /// Build an index from sources, rejecting invalid passage sizes.
    ///
    /// A summary cannot be used in place of a source set:
    /// ```compile_fail
    /// use wefton_context_index::{BuildOptions, Index, Summary};
    /// let Ok(summary) = Summary::new(String::new(), Vec::new()) else { return };
    /// let _ = Index::build(&summary, &BuildOptions::default());
    /// ```
    pub fn build(sources: &SourceSet, options: &BuildOptions) -> Result<Index, IndexError> {
        let p = options.passage_max_bytes;
        if !(16..=65_536).contains(&p) {
            return Err(IndexError::PassageSizeOutOfRange { given: p });
        }
        let limit_error = || IndexError::TooManyPassages { max: MAX_PASSAGES };
        let mut index = Self {
            tokeniser_version: crate::TOKENISER_VERSION,
            passage_max_bytes: p,
            sources: Vec::new(),
            passages: Vec::new(),
            terms: BTreeMap::new(),
            total_len: 0,
        };
        for source in sources.iter() {
            let source_index = u32::try_from(index.sources.len()).map_err(|_| limit_error())?;
            index.sources.push(IndexedSource {
                id: source.id(),
                kind: source.kind().clone(),
                labels: source.labels().clone(),
                byte_len: source.byte_len(),
                line_count: source.line_count(),
            });
            for piece in partition(source.bytes(), p) {
                let start = usize::try_from(piece.first_byte).map_err(|_| limit_error())?;
                let end = usize::try_from(piece.last_byte)
                    .ok()
                    .and_then(|n| n.checked_add(1))
                    .ok_or_else(limit_error)?;
                let bytes = source.bytes().get(start..end).ok_or_else(limit_error)?;
                let tokens = tokenise(&String::from_utf8_lossy(bytes));
                if tokens.is_empty() {
                    continue;
                }
                if index.passages.len() >= MAX_PASSAGES {
                    return Err(limit_error());
                }
                let ordinal = u32::try_from(index.passages.len()).map_err(|_| limit_error())?;
                let token_len = u32::try_from(tokens.len()).map_err(|_| limit_error())?;
                index.total_len = index
                    .total_len
                    .checked_add(u64::from(token_len))
                    .ok_or_else(limit_error)?;
                let mut frequencies = BTreeMap::<String, u32>::new();
                for token in tokens {
                    let frequency = frequencies.entry(token).or_default();
                    *frequency = frequency.checked_add(1).ok_or_else(limit_error)?;
                }
                index.passages.push(Passage {
                    source_index,
                    range: piece.range,
                    first_byte: piece.first_byte,
                    last_byte: piece.last_byte,
                    token_len,
                });
                for (token, tf) in frequencies {
                    index.terms.entry(token).or_default().push(Posting {
                        passage: ordinal,
                        tf,
                    });
                }
            }
        }
        Ok(index)
    }

    pub fn tokeniser_version(&self) -> u32 {
        self.tokeniser_version
    }
    pub fn passage_max_bytes(&self) -> u32 {
        self.passage_max_bytes
    }
    pub fn sources(&self) -> &[IndexedSource] {
        &self.sources
    }
    pub fn passages(&self) -> &[Passage] {
        &self.passages
    }
    pub fn postings(&self, token: &str) -> Option<&[Posting]> {
        self.terms.get(token).map(Vec::as_slice)
    }
    pub fn term_count(&self) -> usize {
        self.terms.len()
    }
    pub fn total_len(&self) -> u64 {
        self.total_len
    }
}

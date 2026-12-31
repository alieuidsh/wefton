use std::collections::{BTreeMap, BTreeSet};

use crate::bm25::term_score;
use crate::tokenise::tokenise;
use crate::{
    Index, Lang, MAX_QUERY_TERMS, Reference, SearchError, SourceKind, SourceSet, TOKENISER_VERSION,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchOptions {
    pub top_n: u32,
    pub byte_budget: u32,
    pub kinds: Vec<SourceKind>,
    pub labels: Vec<(String, String)>,
    pub lang: Lang,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            top_n: 5,
            byte_budget: 4000,
            kinds: Vec::new(),
            labels: Vec::new(),
            lang: Lang::En,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchStatus {
    Hits,
    EmptyQuery,
    NoKnownToken,
    NoMatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub rank: u32,
    pub reference: Reference,
    pub score: u64,
    pub kind: SourceKind,
    pub passage_bytes: u64,
    pub source_bytes: u64,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResult {
    status: SearchStatus,
    hits: Vec<Hit>,
    total_matches: u32,
    not_shown: u32,
    query_terms_dropped: u32,
    rendered: String,
}

impl SearchResult {
    pub fn status(&self) -> SearchStatus {
        self.status
    }
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }
    pub fn total_matches(&self) -> u32 {
        self.total_matches
    }
    pub fn not_shown(&self) -> u32 {
        self.not_shown
    }
    pub fn query_terms_dropped(&self) -> u32 {
        self.query_terms_dropped
    }
    pub fn rendered(&self) -> &str {
        &self.rendered
    }
}

fn result(status: SearchStatus, dropped: u32, lang: Lang) -> SearchResult {
    let rendered = crate::messages::status(status, lang);
    SearchResult {
        status,
        hits: Vec::new(),
        total_matches: 0,
        not_shown: 0,
        query_terms_dropped: dropped,
        rendered: rendered.to_string(),
    }
}

pub fn search(
    index: &Index,
    sources: &SourceSet,
    query: &str,
    options: &SearchOptions,
) -> Result<SearchResult, SearchError> {
    if !(1..=50).contains(&options.top_n) {
        return Err(SearchError::TopNOutOfRange {
            given: options.top_n,
        });
    }
    if !(128..=64_000).contains(&options.byte_budget) {
        return Err(SearchError::BudgetOutOfRange {
            given: options.byte_budget,
        });
    }
    if index.tokeniser_version() != TOKENISER_VERSION {
        return Err(SearchError::TokeniserVersionMismatch {
            index: index.tokeniser_version(),
            current: TOKENISER_VERSION,
        });
    }
    let mut metadata_mismatch = false;
    for metadata in index.sources() {
        let source = sources
            .get(&metadata.id)
            .ok_or(SearchError::SourceUnavailable { id: metadata.id })?;
        metadata_mismatch |= source.kind() != &metadata.kind
            || source.labels() != &metadata.labels
            || source.byte_len() != metadata.byte_len
            || source.line_count() != metadata.line_count;
    }
    if metadata_mismatch {
        return Err(SearchError::IndexContentMismatch);
    }
    let mut distinct = BTreeSet::new();
    let mut terms = Vec::new();
    let mut dropped = 0_u32;
    for token in tokenise(query) {
        if distinct.insert(token.clone()) {
            if terms.len() < MAX_QUERY_TERMS {
                terms.push(token);
            } else {
                dropped = dropped.saturating_add(1);
            }
        }
    }
    if terms.is_empty() {
        return Ok(result(SearchStatus::EmptyQuery, dropped, options.lang));
    }
    let mut scores = BTreeMap::<u32, u64>::new();
    let n = u64::try_from(index.passages().len()).unwrap_or(u64::MAX);
    let mut known = false;
    for term in &terms {
        if let Some(postings) = index.postings(term) {
            known = true;
            let nt = u64::try_from(postings.len()).unwrap_or(u64::MAX);
            for posting in postings {
                let Some(passage) = usize::try_from(posting.passage)
                    .ok()
                    .and_then(|i| index.passages().get(i))
                else {
                    return Err(SearchError::IndexContentMismatch);
                };
                let score = term_score(n, index.total_len(), nt, posting.tf, passage.token_len);
                let entry = scores.entry(posting.passage).or_default();
                *entry = entry.saturating_add(score);
            }
        }
    }
    if !known {
        return Ok(result(SearchStatus::NoKnownToken, dropped, options.lang));
    }
    let mut matches = Vec::new();
    for (ordinal, score) in scores {
        let passage = usize::try_from(ordinal)
            .ok()
            .and_then(|i| index.passages().get(i))
            .ok_or(SearchError::IndexContentMismatch)?;
        let source = usize::try_from(passage.source_index)
            .ok()
            .and_then(|i| index.sources().get(i))
            .ok_or(SearchError::IndexContentMismatch)?;
        if (!options.kinds.is_empty() && !options.kinds.contains(&source.kind))
            || !options
                .labels
                .iter()
                .all(|(k, v)| source.labels.contains(k, v))
        {
            continue;
        }
        matches.push((score, source, passage));
    }
    matches.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.id.cmp(&b.1.id))
            .then_with(|| a.2.first_byte.cmp(&b.2.first_byte))
    });
    if matches.is_empty() {
        return Ok(result(SearchStatus::NoMatch, dropped, options.lang));
    }
    let mut output = result(SearchStatus::Hits, dropped, options.lang);
    output.total_matches = u32::try_from(matches.len()).unwrap_or(u32::MAX);
    let limit = usize::try_from(options.top_n).unwrap_or(usize::MAX);
    for (position, (score, source, passage)) in matches.into_iter().take(limit).enumerate() {
        output.hits.push(Hit {
            rank: u32::try_from(position)
                .unwrap_or(u32::MAX)
                .saturating_add(1),
            reference: Reference::with_range(source.id, passage.range),
            score,
            kind: source.kind.clone(),
            passage_bytes: passage
                .last_byte
                .saturating_sub(passage.first_byte)
                .saturating_add(1),
            source_bytes: source.byte_len,
            snippet: String::new(),
        });
    }
    terms.retain(|term| index.postings(term).is_some());
    (output.rendered, output.not_shown) = crate::render::render(
        &mut output.hits,
        sources,
        &terms,
        usize::try_from(options.byte_budget).unwrap_or(usize::MAX),
        options.lang,
    );
    Ok(output)
}

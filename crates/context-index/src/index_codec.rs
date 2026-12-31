use sha2::{Digest, Sha256};

use crate::{DecodeError, Index, MAX_PASSAGES, MAX_SOURCES, RefRange, SourceKind, SourceSet};

fn byte_len(n: usize) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

fn short_len(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn text(out: &mut Vec<u8>, value: &str) {
    out.push(byte_len(value.len()));
    out.extend_from_slice(value.as_bytes());
}

impl Index {
    pub fn to_canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"WCIX");
        out.push(1);
        out.extend_from_slice(&self.tokeniser_version.to_le_bytes());
        out.extend_from_slice(&self.passage_max_bytes.to_le_bytes());
        out.extend_from_slice(&count(self.sources.len()).to_le_bytes());
        for source in &self.sources {
            out.extend_from_slice(source.id.as_bytes());
            match &source.kind {
                SourceKind::Message => out.push(0),
                SourceKind::CommandOutput => out.push(1),
                SourceKind::FilePart => out.push(2),
                SourceKind::Decision => out.push(3),
                SourceKind::Report => out.push(4),
                SourceKind::Other(name) => {
                    out.push(5);
                    text(&mut out, name.as_str());
                }
            }
            out.extend_from_slice(&source.byte_len.to_le_bytes());
            out.extend_from_slice(&source.line_count.to_le_bytes());
            out.push(byte_len(source.labels.pairs().len()));
            for (key, value) in source.labels.pairs() {
                text(&mut out, key);
                text(&mut out, value);
            }
        }
        out.extend_from_slice(&count(self.passages.len()).to_le_bytes());
        for passage in &self.passages {
            out.extend_from_slice(&passage.source_index.to_le_bytes());
            let (tag, first, last) = match passage.range {
                RefRange::Lines { first, last } => (0, first, last),
                RefRange::Bytes { first, last } => (1, first, last),
            };
            out.push(tag);
            out.extend_from_slice(&first.to_le_bytes());
            out.extend_from_slice(&last.to_le_bytes());
            out.extend_from_slice(&passage.first_byte.to_le_bytes());
            out.extend_from_slice(&passage.last_byte.to_le_bytes());
            out.extend_from_slice(&passage.token_len.to_le_bytes());
        }
        out.extend_from_slice(&count(self.terms.len()).to_le_bytes());
        for (token, postings) in &self.terms {
            out.extend_from_slice(&short_len(token.len()).to_le_bytes());
            out.extend_from_slice(token.as_bytes());
            out.extend_from_slice(&count(postings.len()).to_le_bytes());
            for posting in postings {
                out.extend_from_slice(&posting.passage.to_le_bytes());
                out.extend_from_slice(&posting.tf.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.total_len.to_le_bytes());
        out.extend_from_slice(&Sha256::digest(&out));
        out
    }
}

fn malformed(field: &'static str) -> DecodeError {
    DecodeError::Malformed { field }
}
fn require(ok: bool, field: &'static str) -> Result<(), DecodeError> {
    ok.then_some(()).ok_or(malformed(field))
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.at.checked_add(len).ok_or(DecodeError::Truncated)?;
        let part = self.bytes.get(self.at..end).ok_or(DecodeError::Truncated)?;
        self.at = end;
        Ok(part)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        self.take(1)?.first().copied().ok_or(DecodeError::Truncated)
    }
    fn number<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        self.take(N)?.try_into().map_err(|_| DecodeError::Truncated)
    }
    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.number()?))
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.number()?))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.number()?))
    }
    fn sized(&mut self) -> Result<Vec<u8>, DecodeError> {
        let n = usize::from(self.u8()?);
        Ok(self.take(n)?.to_vec())
    }
}

struct RawSource {
    id: [u8; 32],
    kind: u8,
    other: Vec<u8>,
    byte_len: u64,
    line_count: u64,
    labels: Vec<(Vec<u8>, Vec<u8>)>,
}

struct RawTerm {
    token: Vec<u8>,
    postings: Vec<crate::Posting>,
}

impl Index {
    pub fn from_canonical_bytes(bytes: &[u8], sources: &SourceSet) -> Result<Index, DecodeError> {
        if bytes.len() < 37 {
            return Err(DecodeError::Truncated);
        }
        if bytes.get(..4) != Some(b"WCIX") {
            return Err(DecodeError::BadMagic);
        }
        let version = *bytes.get(4).ok_or(DecodeError::Truncated)?;
        if version != 1 {
            return Err(DecodeError::UnsupportedFormat { found: version });
        }
        let checksum_at = bytes.len().checked_sub(32).ok_or(DecodeError::Truncated)?;
        let body = bytes.get(..checksum_at).ok_or(DecodeError::Truncated)?;
        let checksum = bytes.get(checksum_at..).ok_or(DecodeError::Truncated)?;
        if Sha256::digest(body).as_slice() != checksum {
            return Err(DecodeError::ChecksumMismatch);
        }
        let mut r = Reader { bytes: body, at: 5 };
        let tokeniser_version = r.u32()?;
        let p = r.u32()?;
        require((16..=65_536).contains(&p), "passage_size")?;
        let declared_source_count = r.u32()?;
        require(declared_source_count <= MAX_SOURCES as u32, "source_count")?;
        let mut raw_sources = Vec::new();
        for _ in 0..declared_source_count {
            let id = r.take(32)?.try_into().map_err(|_| DecodeError::Truncated)?;
            let kind = r.u8()?;
            if kind > 5 {
                return Err(malformed("kind"));
            }
            let other = if kind == 5 { r.sized()? } else { Vec::new() };
            let byte_len = r.u64()?;
            let line_count = r.u64()?;
            let n = r.u8()?;
            let mut labels = Vec::new();
            for _ in 0..n {
                labels.push((r.sized()?, r.sized()?));
            }
            raw_sources.push(RawSource {
                id,
                kind,
                other,
                byte_len,
                line_count,
                labels,
            });
        }
        let declared_passage_count = r.u32()?;
        require(
            declared_passage_count <= MAX_PASSAGES as u32,
            "passage_count",
        )?;
        let mut passages = Vec::new();
        for _ in 0..declared_passage_count {
            let source_index = r.u32()?;
            let tag = r.u8()?;
            if tag > 1 {
                return Err(malformed("range_tag"));
            }
            let first = r.u64()?;
            let last = r.u64()?;
            let range = if tag == 0 {
                RefRange::Lines { first, last }
            } else {
                RefRange::Bytes { first, last }
            };
            passages.push(crate::Passage {
                source_index,
                range,
                first_byte: r.u64()?,
                last_byte: r.u64()?,
                token_len: r.u32()?,
            });
        }
        let term_count = r.u32()?;
        let mut raw_terms = Vec::new();
        for _ in 0..term_count {
            let len = usize::from(r.u16()?);
            let token = r.take(len)?.to_vec();
            let count = r.u32()?;
            let mut postings = Vec::new();
            for _ in 0..count {
                postings.push(crate::Posting {
                    passage: r.u32()?,
                    tf: r.u32()?,
                });
            }
            raw_terms.push(RawTerm { token, postings });
        }
        let total_len = r.u64()?;
        if r.at != body.len() {
            return Err(DecodeError::TrailingBytes);
        }
        validate_decoded(
            sources,
            p,
            tokeniser_version,
            raw_sources,
            passages,
            raw_terms,
            total_len,
        )
    }
}

fn validate_decoded(
    sources: &SourceSet,
    p: u32,
    tokeniser_version: u32,
    raw_sources: Vec<RawSource>,
    passages: Vec<crate::Passage>,
    raw_terms: Vec<RawTerm>,
    total_len: u64,
) -> Result<Index, DecodeError> {
    use crate::{BuildOptions, IndexedSource, Labels, MAX_PASSAGES, MAX_SOURCE_BYTES, SourceId};
    use std::collections::BTreeMap;
    use std::fmt::Write;

    require((16..=65_536).contains(&p), "passage_size")?;
    require(raw_sources.len() <= crate::MAX_SOURCES, "source_count")?;
    if raw_sources
        .windows(2)
        .any(|w| matches!(w, [a, b] if a.id >= b.id))
    {
        return Err(malformed("sources_order"));
    }
    let mut kinds = Vec::new();
    for s in &raw_sources {
        let kind = match s.kind {
            0 => SourceKind::Message,
            1 => SourceKind::CommandOutput,
            2 => SourceKind::FilePart,
            3 => SourceKind::Decision,
            4 => SourceKind::Report,
            5 => SourceKind::other(std::str::from_utf8(&s.other).map_err(|_| malformed("kind"))?)
                .map_err(|_| malformed("kind"))?,
            _ => return Err(malformed("kind")),
        };
        kinds.push(kind);
    }
    for s in &raw_sources {
        if s.byte_len > MAX_SOURCE_BYTES
            || (s.byte_len == 0) != (s.line_count == 0)
            || s.line_count > s.byte_len
        {
            return Err(malformed("source_len"));
        }
    }
    let mut labels = Vec::new();
    for s in &raw_sources {
        let pairs = s
            .labels
            .iter()
            .map(|(k, v)| {
                Ok((
                    std::str::from_utf8(k)
                        .map_err(|_| malformed("label"))?
                        .to_owned(),
                    std::str::from_utf8(v)
                        .map_err(|_| malformed("label"))?
                        .to_owned(),
                ))
            })
            .collect::<Result<Vec<_>, DecodeError>>()?;
        let label = Labels::new(pairs.clone()).map_err(|_| malformed("label"))?;
        require(label.pairs() == pairs, "label")?;
        labels.push(label);
    }
    require(passages.len() <= MAX_PASSAGES, "passage_count")?;
    let lookup = |p: &crate::Passage| {
        usize::try_from(p.source_index)
            .ok()
            .and_then(|i| raw_sources.get(i))
    };
    require(
        passages.iter().all(|p| lookup(p).is_some()),
        "passage_source",
    )?;
    if passages
        .iter()
        .any(|p| lookup(p).is_none_or(|s| p.first_byte > p.last_byte || p.last_byte >= s.byte_len))
    {
        return Err(malformed("passage_span"));
    }
    for passage in &passages {
        let s = lookup(passage).ok_or_else(|| malformed("passage_source"))?;
        let valid = match passage.range {
            RefRange::Bytes { first, last } => {
                first == passage.first_byte && last == passage.last_byte
            }
            RefRange::Lines { first, last } => {
                first >= 1
                    && first <= last
                    && last <= s.line_count
                    && last - first <= passage.last_byte - passage.first_byte
                    && (first == 1) == (passage.first_byte == 0)
                    && (last == s.line_count) == (passage.last_byte == s.byte_len - 1)
            }
        };
        require(valid, "passage_range")?;
    }
    if passages.windows(2).any(|w| {
        matches!(w, [a, b] if (a.source_index, a.first_byte) >= (b.source_index, b.first_byte)
            || (a.source_index == b.source_index && a.last_byte >= b.first_byte))
    }) {
        return Err(malformed("passage_order"));
    }
    require(passages.iter().all(|p| p.token_len > 0), "passage_len")?;
    let mut tokens = Vec::new();
    for term in &raw_terms {
        let token = std::str::from_utf8(&term.token).map_err(|_| malformed("term_utf8"))?;
        require(
            !token.is_empty() && token.chars().count() <= crate::TOKEN_CAP_CHARS,
            "term_utf8",
        )?;
        tokens.push(token.to_owned());
    }
    let ordered = tokens.windows(2).all(|w| matches!(w, [a, b] if a < b));
    require(ordered, "term_order")?;
    for term in &raw_terms {
        if term.postings.is_empty()
            || term
                .postings
                .windows(2)
                .any(|w| matches!(w, [a, b] if a.passage >= b.passage))
            || term.postings.iter().any(|v| {
                usize::try_from(v.passage)
                    .ok()
                    .is_none_or(|i| i >= passages.len())
            })
        {
            return Err(malformed("posting_order"));
        }
    }
    for term in &raw_terms {
        for posting in &term.postings {
            let passage = usize::try_from(posting.passage)
                .ok()
                .and_then(|i| passages.get(i))
                .ok_or_else(|| malformed("posting_order"))?;
            let valid = posting.tf > 0 && posting.tf <= passage.token_len;
            require(valid, "posting_tf")?;
        }
    }
    let mut sums = vec![0u64; passages.len()];
    for term in &raw_terms {
        for posting in &term.postings {
            let sum = usize::try_from(posting.passage)
                .ok()
                .and_then(|i| sums.get_mut(i))
                .ok_or_else(|| malformed("posting_order"))?;
            *sum = sum
                .checked_add(u64::from(posting.tf))
                .ok_or_else(|| malformed("posting_sum"))?;
        }
    }
    if sums
        .iter()
        .zip(&passages)
        .any(|(sum, p)| *sum != u64::from(p.token_len))
    {
        return Err(malformed("posting_sum"));
    }
    let sum = passages
        .iter()
        .try_fold(0u64, |sum, p| sum.checked_add(u64::from(p.token_len)))
        .ok_or_else(|| malformed("total_len"))?;
    require(sum == total_len, "total_len")?;
    let mut metadata = Vec::new();
    for ((s, kind), labels) in raw_sources.iter().zip(kinds).zip(labels) {
        let mut hex = String::new();
        for byte in s.id {
            let _ = write!(hex, "{byte:02x}");
        }
        let id = SourceId::from_hex(&hex).ok_or_else(|| malformed("source_content"))?;
        metadata.push(IndexedSource {
            id,
            kind,
            labels,
            byte_len: s.byte_len,
            line_count: s.line_count,
        });
    }
    for s in &metadata {
        if sources.get(&s.id).is_none() {
            return Err(DecodeError::MissingSource { id: s.id });
        }
    }
    let mut selected = SourceSet::new();
    for s in &metadata {
        let source = sources
            .get(&s.id)
            .ok_or(DecodeError::MissingSource { id: s.id })?;
        if source.kind() != &s.kind
            || source.labels() != &s.labels
            || source.byte_len() != s.byte_len
            || source.line_count() != s.line_count
        {
            return Err(malformed("source_content"));
        }
        selected
            .insert(source.clone())
            .map_err(|_| malformed("source_content"))?;
    }
    let mut cached_source = None;
    let mut line_starts = Vec::new();
    for passage in &passages {
        let meta = usize::try_from(passage.source_index)
            .ok()
            .and_then(|i| metadata.get(i))
            .ok_or_else(|| malformed("source_content"))?;
        let source = sources
            .get(&meta.id)
            .ok_or_else(|| malformed("source_content"))?;
        let bytes = source.bytes();
        let byte_len = u64::try_from(bytes.len()).map_err(|_| malformed("source_content"))?;
        if cached_source != Some(passage.source_index) {
            line_starts.clear();
            line_starts.push(0u64);
            for (index, byte) in bytes.iter().enumerate() {
                let next = index
                    .checked_add(1)
                    .ok_or_else(|| malformed("source_content"))?;
                if *byte == b'\n' && next < bytes.len() {
                    let start = u64::try_from(next).map_err(|_| malformed("source_content"))?;
                    line_starts.push(start);
                }
            }
            cached_source = Some(passage.source_index);
        }
        let valid = match passage.range {
            RefRange::Lines { first, last } => {
                let start_index = first.checked_sub(1).and_then(|n| usize::try_from(n).ok());
                let end_index = usize::try_from(last).ok();
                let start = start_index.and_then(|i| line_starts.get(i)).copied();
                let end = end_index
                    .and_then(|i| line_starts.get(i))
                    .copied()
                    .unwrap_or(byte_len)
                    .checked_sub(1);
                start == Some(passage.first_byte) && end == Some(passage.last_byte)
            }
            RefRange::Bytes { .. } => {
                let next = line_starts.partition_point(|start| *start <= passage.first_byte);
                let start = next
                    .checked_sub(1)
                    .and_then(|i| line_starts.get(i))
                    .copied();
                let end = line_starts.get(next).copied().unwrap_or(byte_len);
                start.is_some_and(|start| passage.last_byte < end && end - start > u64::from(p))
            }
        };
        require(valid, "source_content")?;
    }
    let terms: BTreeMap<_, _> = tokens
        .into_iter()
        .zip(raw_terms.into_iter().map(|t| t.postings))
        .collect();
    let index = Index {
        tokeniser_version,
        passage_max_bytes: p,
        sources: metadata,
        passages,
        terms,
        total_len,
    };
    if tokeniser_version == crate::TOKENISER_VERSION {
        let rebuilt = Index::build(
            &selected,
            &BuildOptions {
                passage_max_bytes: p,
            },
        )
        .map_err(|_| malformed("source_content"))?;
        require(rebuilt == index, "source_content")?;
    }
    Ok(index)
}

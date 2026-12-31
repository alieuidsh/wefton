use std::collections::BTreeMap;

use crate::resolve::line_offsets;
use crate::{RefRange, Reference, Resolution, Source, SourceId, SourceSet, Summary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageStatus {
    Full,
    Partial,
    NotCovered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uncovered {
    pub first_byte: u64,
    pub last_byte: u64,
    pub first_line: u64,
    pub last_line: u64,
    pub line_aligned: bool,
}

impl Uncovered {
    pub fn range(&self) -> RefRange {
        if self.line_aligned {
            RefRange::Lines {
                first: self.first_line,
                last: self.last_line,
            }
        } else {
            RefRange::Bytes {
                first: self.first_byte,
                last: self.last_byte,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceCoverage {
    pub id: SourceId,
    pub byte_len: u64,
    pub status: CoverageStatus,
    pub covered_bytes: u64,
    pub uncovered: Vec<Uncovered>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefLocation {
    pub summary_index: u32,
    pub ref_index: u32,
    pub reference: Reference,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageReport {
    pub sources: Vec<SourceCoverage>,
    pub unknown: Vec<RefLocation>,
    pub out_of_bounds: Vec<RefLocation>,
}

type Intervals = BTreeMap<SourceId, Vec<(u64, u64)>>;

pub fn coverage(sources: &SourceSet, summaries: &[Summary]) -> CoverageReport {
    let mut intervals = Intervals::new();
    let mut unknown = Vec::new();
    let mut out_of_bounds = Vec::new();
    for (summary_index, summary) in summaries.iter().enumerate() {
        for (ref_index, reference) in summary.refs().iter().enumerate() {
            let location = || RefLocation {
                summary_index: u32::try_from(summary_index).unwrap_or(u32::MAX),
                ref_index: u32::try_from(ref_index).unwrap_or(u32::MAX),
                reference: *reference,
            };
            match sources.resolve(reference) {
                Resolution::UnknownSource => unknown.push(location()),
                Resolution::RangeOutOfBounds(_) => out_of_bounds.push(location()),
                Resolution::Bytes(result) => {
                    let ranges = intervals.entry(reference.id).or_default();
                    if let Ok(len) = u64::try_from(result.bytes.len())
                        && len != 0
                        && let Some(end) = result.first_byte.checked_add(len)
                    {
                        ranges.push((result.first_byte, end));
                    }
                }
            }
        }
    }
    let sources = sources
        .iter()
        .map(|source| source_coverage(source, intervals.remove(&source.id())))
        .collect();
    CoverageReport {
        sources,
        unknown,
        out_of_bounds,
    }
}

fn source_coverage(source: &Source, ranges: Option<Vec<(u64, u64)>>) -> SourceCoverage {
    let referenced = ranges.is_some();
    let mut ranges = ranges.unwrap_or_default();
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    let mut covered_bytes = 0_u64;
    let mut cursor = 0_u64;
    let mut uncovered = Vec::new();
    for (start, end) in merged {
        if cursor < start
            && let Some(gap) = uncovered_interval(source, cursor, start)
        {
            uncovered.push(gap);
        }
        if let Some(len) = end.checked_sub(start)
            && let Some(total) = covered_bytes.checked_add(len)
        {
            covered_bytes = total;
        }
        cursor = end;
    }
    if cursor < source.byte_len()
        && let Some(gap) = uncovered_interval(source, cursor, source.byte_len())
    {
        uncovered.push(gap);
    }
    let status = if !referenced {
        CoverageStatus::NotCovered
    } else if covered_bytes == source.byte_len() {
        CoverageStatus::Full
    } else {
        CoverageStatus::Partial
    };
    SourceCoverage {
        id: source.id(),
        byte_len: source.byte_len(),
        status,
        covered_bytes,
        uncovered,
    }
}

fn line_at(source: &Source, offset: usize) -> Option<u64> {
    let mut low = 1_u64;
    let mut high = source.line_count();
    while low <= high {
        let mid = low.checked_add(high.checked_sub(low)? / 2)?;
        let (start, end) = line_offsets(source.bytes(), mid, mid)?;
        if offset < start {
            high = mid.checked_sub(1)?;
        } else if offset >= end {
            low = mid.checked_add(1)?;
        } else {
            return Some(mid);
        }
    }
    None
}

fn uncovered_interval(source: &Source, start: u64, end: u64) -> Option<Uncovered> {
    if start >= end || end > source.byte_len() {
        return None;
    }
    let first = usize::try_from(start).ok()?;
    let end_offset = usize::try_from(end).ok()?;
    let last = end_offset.checked_sub(1)?;
    let first_line = line_at(source, first)?;
    let last_line = line_at(source, last)?;
    let line_aligned =
        line_offsets(source.bytes(), first_line, last_line) == Some((first, end_offset));
    Some(Uncovered {
        first_byte: start,
        last_byte: end.checked_sub(1)?,
        first_line,
        last_line,
        line_aligned,
    })
}

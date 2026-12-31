use wefton_context_index::CoverageStatus::{Full, NotCovered, Partial};
use wefton_context_index::{
    CoverageReport, CoverageStatus, Labels, RefLocation, RefRange, Reference, Source,
    SourceCoverage, SourceId, SourceKind, SourceSet, Summary, SummaryError, Uncovered, coverage,
};

fn add(set: &mut SourceSet, kind: SourceKind, bytes: &[u8]) -> Result<SourceId, String> {
    let source = Source::new(kind, bytes.to_vec(), Labels::default())
        .map_err(|error| format!("{error:?}"))?;
    let id = source.id();
    set.insert(source).map_err(|error| format!("{error:?}"))?;
    Ok(id)
}

fn summary(refs: Vec<Reference>) -> Result<Summary, String> {
    Summary::new(String::new(), refs).map_err(|error| format!("{error:?}"))
}

fn lines(id: SourceId, first: u64, last: u64) -> Reference {
    Reference::with_range(id, RefRange::Lines { first, last })
}

fn bytes(id: SourceId, first: u64, last: u64) -> Reference {
    Reference::with_range(id, RefRange::Bytes { first, last })
}

fn gap(s: u64, e: u64, first: u64, last: u64, aligned: bool) -> Uncovered {
    Uncovered {
        first_byte: s,
        last_byte: e,
        first_line: first,
        last_line: last,
        line_aligned: aligned,
    }
}

fn entry(
    id: SourceId,
    len: u64,
    status: CoverageStatus,
    count: u64,
    gaps: Vec<Uncovered>,
) -> SourceCoverage {
    SourceCoverage {
        id,
        byte_len: len,
        status,
        covered_bytes: count,
        uncovered: gaps,
    }
}

fn location(summary_index: u32, ref_index: u32, reference: Reference) -> RefLocation {
    RefLocation {
        summary_index,
        ref_index,
        reference,
    }
}

#[test]
fn u5_three_sources_two_summaries() -> Result<(), String> {
    let mut set = SourceSet::new();
    let a = add(&mut set, SourceKind::FilePart, b"a1\na2\na3\na4\n")?;
    let b = add(&mut set, SourceKind::CommandOutput, b"b1\nb2\nb3\nb4\nb5\n")?;
    let c = add(&mut set, SourceKind::Message, b"c1\n")?;
    let z = Reference::whole(SourceId::of_bytes(b"zzz"));
    let bad = lines(c, 2, 3);
    let summaries = [
        summary(vec![lines(a, 1, 2), lines(b, 2, 2)])?,
        summary(vec![bytes(a, 6, 11), bytes(b, 10, 12), z, bad])?,
    ];
    let expected = CoverageReport {
        sources: vec![
            entry(
                b,
                15,
                Partial,
                6,
                vec![
                    gap(0, 2, 1, 1, true),
                    gap(6, 9, 3, 4, false),
                    gap(13, 14, 5, 5, false),
                ],
            ),
            entry(c, 3, NotCovered, 0, vec![gap(0, 2, 1, 1, true)]),
            entry(a, 12, Full, 12, vec![]),
        ],
        unknown: vec![location(1, 2, z)],
        out_of_bounds: vec![location(1, 3, bad)],
    };
    assert_eq!(coverage(&set, &summaries), expected);
    Ok(())
}

#[test]
fn u5_empty_source() -> Result<(), String> {
    let mut set = SourceSet::new();
    let id = add(&mut set, SourceKind::Message, b"")?;
    let check = |status| CoverageReport {
        sources: vec![entry(id, 0, status, 0, vec![])],
        unknown: vec![],
        out_of_bounds: vec![],
    };
    assert_eq!(coverage(&set, &[]), check(NotCovered));
    let whole = summary(vec![Reference::whole(id)])?;
    assert_eq!(coverage(&set, &[whole]), check(Full));
    let bad = lines(id, 1, 1);
    let mut expected = check(NotCovered);
    expected.out_of_bounds.push(location(0, 0, bad));
    assert_eq!(coverage(&set, &[summary(vec![bad])?]), expected);
    Ok(())
}

#[test]
fn u5_adjacent_merge() -> Result<(), String> {
    let mut set = SourceSet::new();
    let a = add(&mut set, SourceKind::Message, b"a1\na2\na3\na4\n")?;
    let b = add(&mut set, SourceKind::Message, b"b1\nb2\nb3\nb4\nb5\n")?;
    let refs = vec![
        lines(a, 1, 1),
        lines(a, 2, 2),
        bytes(b, 0, 5),
        bytes(b, 3, 8),
    ];
    let report = coverage(&set, &[summary(refs)?]);
    assert_eq!(
        report.sources,
        vec![
            entry(b, 15, Partial, 9, vec![gap(9, 14, 4, 5, true)]),
            entry(a, 12, Partial, 6, vec![gap(6, 11, 3, 4, true)]),
        ],
    );
    assert!(report.unknown.is_empty());
    assert!(report.out_of_bounds.is_empty());
    Ok(())
}

#[test]
fn u5_range_form() -> Result<(), String> {
    let mut set = SourceSet::new();
    let b = add(&mut set, SourceKind::Message, b"b1\nb2\nb3\nb4\nb5\n")?;
    let result = coverage(&set, &[summary(vec![lines(b, 2, 2), bytes(b, 10, 12)])?]);
    let first = result.sources.first().ok_or("missing source")?;
    assert_eq!(
        first.uncovered.first().map(Uncovered::range),
        Some(RefRange::Lines { first: 1, last: 1 }),
    );
    assert_eq!(
        first.uncovered.get(1).map(Uncovered::range),
        Some(RefRange::Bytes { first: 6, last: 9 }),
    );
    let mut set = SourceSet::new();
    let id = add(&mut set, SourceKind::Message, b"one\ntwo")?;
    let result = coverage(&set, &[]);
    assert_eq!(
        result.sources,
        vec![entry(id, 7, NotCovered, 0, vec![gap(0, 6, 1, 2, true)])],
    );
    assert_eq!(
        gap(0, 6, 1, 2, true).range(),
        RefRange::Lines { first: 1, last: 2 }
    );
    Ok(())
}

#[test]
fn u5_summary_caps() -> Result<(), String> {
    let r = Reference::whole(SourceId::of_bytes(b"x"));
    let text_error = SummaryError::TextTooLarge {
        len: 65_537,
        max: 65_536,
    };
    let refs_error = SummaryError::TooManyRefs {
        count: 257,
        max: 256,
    };
    for (text_len, ref_count, error) in [
        (65_537, 0, &text_error),
        (0, 257, &refs_error),
        (65_537, 257, &text_error),
    ] {
        let result = Summary::new("x".repeat(text_len), vec![r; ref_count]);
        assert_eq!(result, Err(error.clone()));
    }
    assert_eq!(refs_error.code(), "too_many_refs");
    assert_eq!(
        SummaryError::TextTooLarge { len: 1, max: 0 }.code(),
        "text_too_large"
    );
    let valid =
        Summary::new("x".repeat(65_536), vec![r; 256]).map_err(|error| format!("{error:?}"))?;
    assert_eq!(valid.text().len(), 65_536);
    assert_eq!(valid.refs(), vec![r; 256]);
    Ok(())
}

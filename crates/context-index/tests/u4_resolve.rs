use wefton_context_index::{
    Bounds, Labels, Lang, RefRange, Reference, Resolution, ResolvedBytes, Source, SourceId,
    SourceKind, SourceSet, Unit,
};

fn add(set: &mut SourceSet, bytes: &[u8]) -> Result<SourceId, String> {
    let source = Source::new(SourceKind::Message, bytes.to_vec(), Labels::default())
        .map_err(|error| format!("{error:?}"))?;
    let id = source.id();
    set.insert(source).map_err(|error| format!("{error:?}"))?;
    Ok(id)
}

fn picked(bytes: &[u8], first_byte: u64, start: bool, end: bool) -> Resolution<'_> {
    Resolution::Bytes(ResolvedBytes {
        bytes,
        first_byte,
        starts_mid_char: start,
        ends_mid_char: end,
    })
}

fn lines(first: u64, last: u64) -> RefRange {
    RefRange::Lines { first, last }
}

fn bytes(first: u64, last: u64) -> RefRange {
    RefRange::Bytes { first, last }
}

fn bounds(unit: Unit, count: u64) -> Resolution<'static> {
    Resolution::RangeOutOfBounds(Bounds { unit, count })
}

#[test]
fn u4_resolve_table() -> Result<(), String> {
    let mut set = SourceSet::new();
    let a = add(&mut set, b"a1\na2\na3\na4\n")?;
    let k = add(&mut set, "快取\n".as_bytes())?;
    let e = add(&mut set, b"")?;
    let z = SourceId::of_bytes(b"zzz");
    let cases = [
        (a, None, picked(b"a1\na2\na3\na4\n", 0, false, false)),
        (a, Some(lines(2, 3)), picked(b"a2\na3\n", 3, false, false)),
        (a, Some(bytes(3, 7)), picked(b"a2\na3", 3, false, false)),
        (a, Some(lines(3, 9)), bounds(Unit::Lines, 4)),
        (a, Some(bytes(0, 12)), bounds(Unit::Bytes, 12)),
        (z, None, Resolution::UnknownSource),
        (
            k,
            Some(bytes(0, 2)),
            picked(&[0xe5, 0xbf, 0xab], 0, false, false),
        ),
        (
            k,
            Some(bytes(1, 4)),
            picked(&[0xbf, 0xab, 0xe5, 0x8f], 1, true, true),
        ),
        (
            k,
            Some(bytes(3, 5)),
            picked(&[0xe5, 0x8f, 0x96], 3, false, false),
        ),
        (
            k,
            Some(lines(1, 1)),
            picked("快取\n".as_bytes(), 0, false, false),
        ),
        (e, None, picked(b"", 0, false, false)),
        (e, Some(lines(1, 1)), bounds(Unit::Lines, 0)),
        (e, Some(bytes(0, 0)), bounds(Unit::Bytes, 0)),
    ];
    for (id, range, expected) in cases {
        assert_eq!(set.resolve(&Reference { id, range }), expected);
    }
    Ok(())
}

#[test]
fn u4_mid_char_flags() -> Result<(), String> {
    let mut set = SourceSet::new();
    let k = add(&mut set, "快取\n".as_bytes())?;
    for (range, expected) in [
        (bytes(0, 2), picked(&[0xe5, 0xbf, 0xab], 0, false, false)),
        (
            bytes(1, 4),
            picked(&[0xbf, 0xab, 0xe5, 0x8f], 1, true, true),
        ),
        (bytes(3, 5), picked(&[0xe5, 0x8f, 0x96], 3, false, false)),
        (lines(1, 1), picked("快取\n".as_bytes(), 0, false, false)),
    ] {
        assert_eq!(set.resolve(&Reference::with_range(k, range)), expected);
    }
    let id = add(&mut set, &[0xff, 0x80, 0x41])?;
    let range = bytes(1, 1);
    assert_eq!(
        set.resolve(&Reference::with_range(id, range)),
        picked(&[0x80], 1, true, false),
    );
    let id = add(&mut set, &[0x80, b'\n'])?;
    assert_eq!(
        set.resolve(&Reference::whole(id)),
        picked(&[0x80, b'\n'], 0, true, false),
    );
    assert_eq!(
        set.resolve(&Reference::with_range(id, lines(1, 1))),
        picked(&[0x80, b'\n'], 0, true, false),
    );
    let id = add(&mut set, &[b'\n', 0x80])?;
    assert_eq!(
        set.resolve(&Reference::with_range(id, lines(1, 1))),
        picked(b"\n", 0, false, true),
    );
    Ok(())
}

#[test]
fn u4_zero_byte_and_crlf() -> Result<(), String> {
    let mut set = SourceSet::new();
    let empty = add(&mut set, b"")?;
    assert_eq!(
        set.resolve(&Reference::whole(empty)),
        picked(b"", 0, false, false),
    );
    for (range, expected) in [
        (lines(1, 1), bounds(Unit::Lines, 0)),
        (bytes(0, 0), bounds(Unit::Bytes, 0)),
    ] {
        assert_eq!(set.resolve(&Reference::with_range(empty, range)), expected);
    }
    let id = add(&mut set, b"a\r\nb")?;
    for (range, expected) in [
        (lines(1, 1), picked(b"a\r\n", 0, false, false)),
        (lines(2, 2), picked(b"b", 3, false, false)),
        (lines(0, 3), bounds(Unit::Lines, 2)),
        (bytes(9, 3), bounds(Unit::Bytes, 4)),
        (lines(1, u64::MAX), bounds(Unit::Lines, 2)),
        (bytes(u64::MAX, u64::MAX), bounds(Unit::Bytes, 4)),
    ] {
        assert_eq!(set.resolve(&Reference::with_range(id, range)), expected);
    }
    Ok(())
}

#[test]
fn u4_failure_text() {
    let cases = [
        (
            Resolution::UnknownSource,
            "unknown_source",
            "unknown_source",
            "未知來源",
        ),
        (
            bounds(Unit::Lines, 4),
            "range_out_of_bounds",
            "range_out_of_bounds: lines 1..=4",
            "範圍越界：行 1..=4",
        ),
        (
            bounds(Unit::Bytes, 12),
            "range_out_of_bounds",
            "range_out_of_bounds: bytes 0..=11",
            "範圍越界：位元組 0..=11",
        ),
        (
            bounds(Unit::Lines, 0),
            "range_out_of_bounds",
            "range_out_of_bounds: lines none",
            "範圍越界：行 無",
        ),
        (
            bounds(Unit::Bytes, 0),
            "range_out_of_bounds",
            "range_out_of_bounds: bytes none",
            "範圍越界：位元組 無",
        ),
    ];
    for (result, code, en, zh) in cases {
        assert_eq!(result.code(), code);
        assert_eq!(result.failure_text(Lang::En).as_deref(), Some(en));
        assert_eq!(result.failure_text(Lang::ZhHant).as_deref(), Some(zh));
    }
    let result = picked(b"x", 0, false, false);
    assert_eq!(result.code(), "bytes");
    assert_eq!(result.failure_text(Lang::En), None);
    assert_eq!(result.failure_text(Lang::ZhHant), None);
}

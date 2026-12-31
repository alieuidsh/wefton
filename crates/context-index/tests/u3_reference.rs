use wefton_context_index::{RefError, RefRange, Reference, SourceId};

const HASH: &str = "6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb";

fn source_id() -> Result<SourceId, String> {
    SourceId::from_hex(HASH).ok_or_else(|| "fixture hash is invalid".to_string())
}

#[test]
fn u3_roundtrip() -> Result<(), String> {
    let id = source_id()?;
    let cases = [
        (None, ""),
        (Some(RefRange::Lines { first: 3, last: 4 }), "#L3-4"),
        (Some(RefRange::Lines { first: 2, last: 2 }), "#L2-2"),
        (Some(RefRange::Bytes { first: 0, last: 11 }), "#B0-11"),
    ];
    for (range, suffix) in cases {
        let reference = Reference { id, range };
        let expected = format!("ref:{HASH}{suffix}");
        assert_eq!(reference.to_text(), expected);
        assert_eq!(Reference::parse(&expected), Ok(reference));
    }
    Ok(())
}

#[test]
fn u3_parse_errors() -> Result<(), String> {
    let id = source_id()?;
    let prefix = format!("ref:{HASH}");
    let cases = [
        (String::new(), RefError::MissingPrefix),
        (format!("REF:{HASH}"), RefError::MissingPrefix),
        (format!("ref:{}", "a".repeat(63)), RefError::BadHash),
        (format!("ref:{}", "a".repeat(65)), RefError::BadHash),
        (format!("ref:{}", HASH.to_uppercase()), RefError::BadHash),
        (format!("{prefix}#L3"), RefError::BadRange),
        (format!("{prefix}#L01-2"), RefError::BadRange),
        (format!("{prefix}#L1-2x"), RefError::BadRange),
        (format!("{prefix}#X1-2"), RefError::BadRange),
        (format!("{prefix}#"), RefError::BadRange),
        (
            format!("{prefix}#B0-18446744073709551616"),
            RefError::NumberTooLarge,
        ),
        (format!("{prefix}#L0-3"), RefError::RangeOrder),
        (format!("{prefix}#L5-3"), RefError::RangeOrder),
        (format!("{prefix}#B9-3"), RefError::RangeOrder),
        ("ref:bad#X1-2".to_string(), RefError::BadHash),
        (
            format!("{prefix}#B18446744073709551616-0"),
            RefError::NumberTooLarge,
        ),
        (format!("{prefix}#L1-2é"), RefError::BadRange),
    ];
    for (text, error) in cases {
        assert_eq!(Reference::parse(&text), Err(error), "{text}");
    }
    assert_eq!(
        Reference::parse(&format!("{prefix}#B0-0")),
        Ok(Reference::with_range(
            id,
            RefRange::Bytes { first: 0, last: 0 },
        )),
    );
    assert_eq!(
        Reference::parse(&format!("{prefix}#L1-18446744073709551615")),
        Ok(Reference::with_range(
            id,
            RefRange::Lines {
                first: 1,
                last: u64::MAX,
            },
        )),
    );
    for (error, code) in [
        (RefError::MissingPrefix, "missing_prefix"),
        (RefError::BadHash, "bad_hash"),
        (RefError::BadRange, "bad_range"),
        (RefError::NumberTooLarge, "number_too_large"),
        (RefError::RangeOrder, "range_order"),
    ] {
        assert_eq!(error.code(), code);
    }
    Ok(())
}

#[test]
fn u3_roundtrip_enumerated() -> Result<(), String> {
    let id = source_id()?;
    let whole = Reference::whole(id);
    assert_eq!(Reference::parse(&whole.to_text()), Ok(whole));
    for first in 0..=6 {
        for last in 0..=6 {
            for unit in ['L', 'B'] {
                let result = if unit == 'L' {
                    RefRange::lines(first, last)
                } else {
                    RefRange::bytes(first, last)
                };
                let text = format!("ref:{HASH}#{unit}{first}-{last}");
                if first > last || (unit == 'L' && first == 0) {
                    assert_eq!(result, Err(RefError::RangeOrder));
                    assert_eq!(Reference::parse(&text), Err(RefError::RangeOrder));
                } else {
                    let range = result.map_err(|error| format!("{error:?}"))?;
                    let reference = Reference::with_range(id, range);
                    assert_eq!(reference.to_text(), text);
                    assert_eq!(Reference::parse(&text), Ok(reference));
                }
            }
        }
    }
    Ok(())
}

use sha2::{Digest, Sha256};
use wefton_context_index::{
    BuildOptions, DecodeError, Index, Labels, MAX_PASSAGES, MAX_SOURCES, Source, SourceKind,
    SourceSet,
};
fn source_set(bytes: &[u8]) -> SourceSet {
    let mut set = SourceSet::new();
    add(&mut set, SourceKind::Message, bytes, None);
    set
}
fn add(set: &mut SourceSet, kind: SourceKind, bytes: &[u8], stage: Option<&str>) {
    let pairs = stage.map(|v| vec![("stage".into(), v.into())]);
    let labels = Labels::new(pairs.unwrap_or_default()).expect("labels");
    set.insert(Source::new(kind, bytes.to_vec(), labels).expect("source"))
        .expect("insert");
}
fn index(set: &SourceSet, p: u32) -> Index {
    let options = BuildOptions {
        passage_max_bytes: p,
    };
    Index::build(set, &options).expect("build")
}
fn reseal(bytes: &mut Vec<u8>) {
    bytes.truncate(bytes.len() - 32);
    let sum = Sha256::digest(&*bytes);
    bytes.extend_from_slice(&sum);
}
fn mutate(bytes: &[u8], offset: usize, data: &[u8]) -> Vec<u8> {
    let mut copy = bytes.to_vec();
    copy[offset..offset + data.len()].copy_from_slice(data);
    reseal(&mut copy);
    copy
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn decoded(bytes: &[u8], set: &SourceSet) -> Result<Index, DecodeError> {
    Index::from_canonical_bytes(bytes, set)
}
fn check(bytes: &[u8], set: &SourceSet, error: DecodeError) {
    assert_eq!(decoded(bytes, set), Err(error));
}
fn malformed(field: &'static str) -> DecodeError {
    DecodeError::Malformed { field }
}
fn corpus(reverse: bool) -> SourceSet {
    use SourceKind::{CommandOutput as C, Decision as D, FilePart as F, Message as M, Report as R};
    let rows = [
        (
            M,
            "Deploy the service after the build passes.\nThe build log is in the report.\n",
            Some("dev"),
        ),
        (
            C,
            "error: build failed\nerror: cache directory missing\n",
            Some("ci"),
        ),
        (
            F,
            "fn load_config() {\n    let cacheDir = read_dir(\"src/core/store.js\");\n}\n",
            None,
        ),
        (D, "決定：使用 BM25 排序，不使用向量搜尋。\n", None),
        (R, "今日報告：建置失敗，快取目錄遺失。\n", None),
        (M, "請檢查 cache 目錄是否存在，並重新 build。\n", None),
        (
            M,
            "Cache the build output; the build is fast.\n",
            Some("ci"),
        ),
        (C, "ok: tests passed\n", None),
        (M, "ping pong\n", None),
        (C, "pong ping\n", None),
    ];
    let mut set = SourceSet::new();
    let mut rows = rows.to_vec();
    if reverse {
        rows.reverse();
    }
    for (kind, text, stage) in rows {
        add(&mut set, kind, text.as_bytes(), stage);
    }
    set
}
#[test]
fn u10_tiny_bytes() {
    let set = source_set(b"hi\n");
    let actual = index(&set, 1024).to_canonical_bytes();
    let expected = concat!(
        "5743495801010000000004000001000000",
        "98ea6e4f216f2fb4b69fff9b3a44842c38686ca685f3f55dc48c5d3fb1107be4",
        "000300000000000000010000000000000000010000000000000000",
        "010000000000000001000000000000000000000000000000020000000000000001000000",
        "01000000020068690100000000000000010000000100000000000000",
        "5f7c2251e819b30c6626d1ea8e20b325f4415f13b834f3bfc33378c9c5e4763d"
    );
    assert_eq!(actual.len(), 172);
    assert_eq!(hex(&actual), expected);
}
#[test]
fn u10_codec_roundtrip() {
    let set = corpus(false);
    let built = index(&set, 1024);
    assert_eq!(decoded(&built.to_canonical_bytes(), &set), Ok(built));
    let set = source_set(b"aaaaaaaaa\nbbbbbbbbb\n");
    let bytes = index(&set, 16).to_canonical_bytes();
    let bytes = mutate(&bytes, 100, &8u64.to_le_bytes());
    let sha = "0fd033b10b955efc52aa5171cbafe72aca8f02cea5bf011959b6cb135d62c189";
    assert_eq!(hex(&bytes[bytes.len() - 32..]), sha);
    check(&bytes, &set, malformed("source_content"));
    let tiny = source_set(b"hi\n");
    for size in [16, 65_536] {
        let built = index(&tiny, size);
        assert_eq!(decoded(&built.to_canonical_bytes(), &tiny), Ok(built));
    }
    let bytes = index(&tiny, 1024).to_canonical_bytes();
    let older = mutate(&bytes, 5, &[2]);
    assert_eq!(
        decoded(&older, &tiny).expect("older").tokeniser_version(),
        2
    );
    for text in [
        "one two three\nfour five six\nseven eight nine\n",
        "abcdefghijklmnopqrstuvwxyz0123456789\nend\n",
        "a\n\nbb\nccc",
    ] {
        let set = source_set(text.as_bytes());
        let bytes = index(&set, 16).to_canonical_bytes();
        let older = mutate(&bytes, 5, &[2]);
        assert_eq!(decoded(&older, &set).expect("older").tokeniser_version(), 2);
    }
    let id = tiny.iter().next().expect("source").id();
    check(&bytes, &SourceSet::new(), DecodeError::MissingSource { id });
}
#[test]
fn u10_codec_errors() {
    let set = source_set(b"hi\n");
    let bytes = index(&set, 1024).to_canonical_bytes();
    for n in 0..bytes.len() {
        let err = if n < 37 {
            DecodeError::Truncated
        } else {
            DecodeError::ChecksumMismatch
        };
        check(&bytes[..n], &set, err);
    }
    let mut appended = bytes.clone();
    appended.push(0);
    check(&appended, &set, DecodeError::ChecksumMismatch);
    for offset in 5..140 {
        let mut bad = bytes.clone();
        bad[offset] ^= 1;
        check(&bad, &set, DecodeError::ChecksumMismatch);
    }
    for (offset, value, error) in [
        (0, 0, DecodeError::BadMagic),
        (4, 2, DecodeError::UnsupportedFormat { found: 2 }),
    ] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        check(&bad, &set, error);
    }
    let cases: &[(usize, &[u8], &str)] = &[
        (9, &15u32.to_le_bytes(), "passage_size"),
        (9, &65_537u32.to_le_bytes(), "passage_size"),
        (49, &[6], "kind"),
        (50, &[0], "source_len"),
        (71, &[1], "passage_source"),
        (75, &[2], "range_tag"),
        (92, &[3], "passage_span"),
        (76, &[2], "passage_range"),
        (108, &[0], "passage_len"),
        (118, &[255], "term_utf8"),
        (124, &[1], "posting_order"),
        (128, &[0], "posting_tf"),
        (108, &[2], "posting_sum"),
        (132, &[2], "total_len"),
    ];
    for (offset, value, field) in cases {
        check(&mutate(&bytes, *offset, value), &set, malformed(field));
    }
    let mut bad = mutate(&bytes, 92, &[1]);
    bad[100] = 0;
    reseal(&mut bad);
    let sha = "03a5e1696ad8027065d5fba8cb9f3d9ce7c0611ca72004870d48c803dd4cbc1b";
    assert_eq!(hex(&bad[140..]), sha);
    check(&bad, &set, malformed("passage_span"));
    for (pos, insert, err) in [
        (140, true, DecodeError::TrailingBytes),
        (139, false, DecodeError::Truncated),
    ] {
        let mut bad = bytes.clone();
        if insert {
            bad.insert(pos, 0);
        } else {
            bad.remove(pos);
        }
        reseal(&mut bad);
        check(&bad, &set, err);
    }
    let mut bad = bytes.clone();
    bad[49] = 5;
    drop(bad.splice(50..50, [1, b'A']));
    reseal(&mut bad);
    check(&bad, &set, malformed("kind"));
    {
        let mut bad = bytes[..13].to_vec();
        bad.extend_from_slice(&65_537u32.to_le_bytes());
        for _ in 0..65_537 {
            bad.extend_from_slice(&bytes[17..67]);
        }
        bad.extend_from_slice(&bytes[67..]);
        reseal(&mut bad);
        check(&bad, &set, malformed("source_count"));
    }
    for (offset, cap, field) in [
        (13, MAX_SOURCES as u32, "source_count"),
        (67, MAX_PASSAGES as u32, "passage_count"),
    ] {
        let mut at_cap_prefix = bytes[..offset + 4 + 32].to_vec();
        at_cap_prefix[offset..offset + 4].copy_from_slice(&cap.to_le_bytes());
        reseal(&mut at_cap_prefix);
        check(&at_cap_prefix, &set, DecodeError::Truncated);
        let over_cap_prefix = mutate(&at_cap_prefix, offset, &(cap + 1).to_le_bytes());
        check(&over_cap_prefix, &set, malformed(field));
    }
    let mut two = source_set(b"hi\n");
    add(&mut two, SourceKind::Message, b"yo\n", None);
    let original = index(&two, 1024).to_canonical_bytes();
    let mut bad = original.clone();
    bad[17..67].copy_from_slice(&original[67..117]);
    bad[67..117].copy_from_slice(&original[17..67]);
    reseal(&mut bad);
    check(&bad, &two, malformed("sources_order"));
    let bad = mutate(&original, 162, &0u32.to_le_bytes());
    check(&bad, &two, malformed("passage_order"));
    let words = source_set(b"hi lo\n");
    let original = index(&words, 1024).to_canonical_bytes();
    let at = original.windows(2).position(|v| v == b"hi").expect("term");
    check(
        &mutate(&original, at, b"zz"),
        &words,
        malformed("term_order"),
    );
    let mut labeled = SourceSet::new();
    let labels = Labels::new(vec![("k".into(), "v".into())]).expect("label");
    let source = Source::new(SourceKind::Message, b"hi\n".to_vec(), labels).expect("source");
    labeled.insert(source).expect("insert");
    let original = index(&labeled, 1024).to_canonical_bytes();
    check(&mutate(&original, 68, b"A"), &labeled, malformed("label"));
    let mut bad = mutate(&bytes, 9, &15u32.to_le_bytes());
    bad[108] = 0;
    reseal(&mut bad);
    check(&bad, &set, malformed("passage_size"));
}
#[test]
fn u10_build_twice_and_order() {
    let first = corpus(false);
    let second = corpus(true);
    assert_eq!(first, second);
    let built = index(&first, 1024);
    let bytes = built.to_canonical_bytes();
    assert_eq!(bytes, index(&first, 1024).to_canonical_bytes());
    assert_eq!(bytes, index(&second, 1024).to_canonical_bytes());
    assert_eq!(bytes.len(), 2341);
    assert_eq!(
        hex(&Sha256::digest(&bytes)),
        "4f0b27f212fa1bc4588e8ccea67b453a1bd7502ee04ccd6b09f02cbe2a0c487b"
    );
    assert_eq!(decoded(&bytes, &first), Ok(built));
}

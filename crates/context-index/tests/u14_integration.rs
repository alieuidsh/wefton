use sha2::{Digest, Sha256};
use wefton_context_index::{
    BuildOptions, BundleOptions, CoverageStatus, Index, Labels, RefRange, Reference, Resolution,
    SearchOptions, Source, SourceKind, SourceSet, Summary, build_bundle, search,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
    let mut rows = rows.to_vec();
    if reverse {
        rows.reverse();
    }
    let mut set = SourceSet::new();
    for (kind, text, stage) in rows {
        let labels = Labels::new(
            stage
                .map(|v| vec![("stage".into(), v.into())])
                .unwrap_or_default(),
        )
        .expect("labels");
        let source = Source::new(kind, text.as_bytes().to_vec(), labels).expect("source");
        set.insert(source).expect("insert");
    }
    set
}

#[test]
fn u14_f17_integration() {
    let a = corpus(false);
    let b = corpus(true);
    assert_eq!(a, b);
    let x = Index::build(&a, &BuildOptions::default()).expect("index");
    let y = Index::build(&b, &BuildOptions::default()).expect("index");
    let bytes = x.to_canonical_bytes();
    assert_eq!(bytes, y.to_canonical_bytes());
    assert_eq!(bytes.len(), 2341);
    assert_eq!(
        hex(&Sha256::digest(&bytes)),
        "4f0b27f212fa1bc4588e8ccea67b453a1bd7502ee04ccd6b09f02cbe2a0c487b"
    );
    assert_eq!(Index::from_canonical_bytes(&bytes, &a), Ok(x.clone()));
    for query in [
        "build failed",
        "cache directory",
        "快取目錄",
        "load_config",
        "建置 build",
        "ping",
    ] {
        let first = search(&x, &a, query, &SearchOptions::default()).expect("search");
        let second = search(&y, &b, query, &SearchOptions::default()).expect("search");
        assert_eq!(first.rendered(), second.rendered());
        assert_eq!(first, second);
    }
}

#[test]
fn u14_fuzz_no_panic() {
    let limit = BuildOptions::default().passage_max_bytes as usize;
    let max_mixed_len = 3000;
    let mixed_lengths = (0..64)
        .chain((64..max_mixed_len).step_by(32))
        .chain(std::iter::once(max_mixed_len))
        .map(|len| (len, false));
    let boundary_lengths = (limit - 1..=limit + 1).map(|len| (len, true));
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let lengths = mixed_lengths.chain(boundary_lengths);
    for (case, (len, single_line_boundary)) in lengths.enumerate() {
        let mut bytes = Vec::with_capacity(len);
        if single_line_boundary {
            bytes.extend(b"alpha ".iter().copied().cycle().take(len));
        }
        while bytes.len() < len {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let remaining = len - bytes.len();
            let chunk: &[u8] = match seed % 8 {
                0 => b"alpha ",
                1 => "快取 ".as_bytes(),
                2 => b"\xff ",
                3 => b"\x00 ",
                4 => b"needle ",
                5 => b"\n",
                6 => b"\r ",
                _ => b"x ",
            };
            bytes.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
        }
        let source = Source::new(SourceKind::Message, bytes, Labels::default()).expect("source");
        let reference = Reference::whole(source.id());
        let source_len = source.byte_len();
        let mut set = SourceSet::new();
        set.insert(source).expect("insert");
        let index = Index::build(&set, &BuildOptions::default()).expect("index");
        if single_line_boundary {
            assert_eq!(
                matches!(index.passages()[0].range, RefRange::Bytes { .. }),
                len > limit
            );
        }
        let encoded = index.to_canonical_bytes();
        assert_eq!(
            Index::from_canonical_bytes(&encoded, &set),
            Ok(index.clone())
        );
        for query in ["alpha", "快取", "needle", "x", "missing", ""] {
            let options = SearchOptions::default();
            let result = search(&index, &set, query, &options).expect("search");
            assert!(result.rendered().len() <= options.byte_budget as usize);
            assert_eq!(
                result.hits().len() as u32 + result.not_shown(),
                result.total_matches().min(options.top_n)
            );
            for hit in result.hits() {
                let Resolution::Bytes(resolved) = set.resolve(&hit.reference) else {
                    panic!("hit reference")
                };
                let decoded = String::from_utf8_lossy(resolved.bytes);
                for segment in hit.snippet.split_inclusive('\n') {
                    if segment.starts_with("[... lines omitted: ")
                        || segment.starts_with("[... bytes omitted: ")
                    {
                        continue;
                    }
                    let text = segment.strip_suffix('\n').unwrap_or(segment);
                    assert!(
                        decoded.contains(text),
                        "snippet segment missing from source"
                    );
                }
            }
        }
        let summary = Summary::new(String::new(), vec![]).expect("summary");
        let bundle = build_bundle(&summary, &set, &BundleOptions::default()).expect("bundle");
        assert!(bundle.rendered().len() <= BundleOptions::default().cap_bytes as usize);
        if case.is_multiple_of(32) || len == max_mixed_len || single_line_boundary {
            let summary = Summary::new(String::new(), vec![reference]).expect("summary");
            let options = BundleOptions::default();
            let bundle = build_bundle(&summary, &set, &options).expect("referenced bundle");
            assert!(bundle.rendered().len() <= options.cap_bytes as usize);
            assert_eq!(bundle.references(), summary.refs());
            assert_eq!(bundle.summary_bytes_total(), 0);
            assert_eq!(bundle.summary_bytes_shown(), 0);
            assert_eq!(bundle.coverage_lines_omitted(), 0);
            let coverage = bundle.coverage();
            assert!(coverage.unknown.is_empty());
            assert!(coverage.out_of_bounds.is_empty());
            assert_eq!(coverage.sources.len(), 1);
            let covered = &coverage.sources[0];
            assert_eq!(covered.id, reference.id);
            assert_eq!(covered.byte_len, source_len);
            assert_eq!(covered.covered_bytes, source_len);
            assert_eq!(covered.status, CoverageStatus::Full);
            assert!(covered.uncovered.is_empty());
            assert!(
                bundle
                    .rendered()
                    .contains(&format!("- {}\n", reference.to_text()))
            );
        }
    }
}

#[test]
fn u14_no_float_no_unsafe() {
    let files = [
        include_str!("../src/lib.rs"),
        include_str!("../src/error.rs"),
        include_str!("../src/kind.rs"),
        include_str!("../src/labels.rs"),
        include_str!("../src/source.rs"),
        include_str!("../src/source_set.rs"),
        include_str!("../src/reference.rs"),
        include_str!("../src/resolve.rs"),
        include_str!("../src/summary.rs"),
        include_str!("../src/coverage.rs"),
        include_str!("../src/messages.rs"),
        include_str!("../src/tokenise/mod.rs"),
        include_str!("../src/tokenise/classes.rs"),
        include_str!("../src/tokenise/words.rs"),
        include_str!("../src/passage.rs"),
        include_str!("../src/index.rs"),
        include_str!("../src/index_codec.rs"),
        include_str!("../src/bm25.rs"),
        include_str!("../src/search.rs"),
        include_str!("../src/snippet.rs"),
        include_str!("../src/render.rs"),
        include_str!("../src/bundle.rs"),
    ];
    for file in files {
        for forbidden in ["f32", "f64", "unsafe"] {
            assert!(!file.contains(forbidden));
        }
    }
}

use sha2::{Digest, Sha256};
use wefton_context_index::{
    BuildOptions, DecodeError, Index, Labels, Lang, RefRange, Reference, Resolution, SearchError,
    SearchOptions, SearchStatus, Source, SourceId, SourceKind, SourceSet, search,
};

fn add(set: &mut SourceSet, kind: SourceKind, text: &str, stage: Option<&str>) -> SourceId {
    let labels = Labels::new(
        stage
            .map(|v| vec![("stage".into(), v.into())])
            .unwrap_or_default(),
    )
    .expect("labels");
    let source = Source::new(kind, text.as_bytes().to_vec(), labels).expect("source");
    let id = source.id();
    set.insert(source).expect("insert");
    id
}
fn corpus(reverse: bool) -> (SourceSet, Vec<SourceId>) {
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
    let ids = rows
        .iter()
        .map(|(_, text, _)| SourceId::of_bytes(text.as_bytes()))
        .collect();
    let mut rows = rows.to_vec();
    if reverse {
        rows.reverse();
    }
    let mut set = SourceSet::new();
    for (kind, text, stage) in rows {
        add(&mut set, kind, text, stage);
    }
    (set, ids)
}
fn build(set: &SourceSet) -> Index {
    Index::build(set, &BuildOptions::default()).expect("index")
}
fn run(
    index: &Index,
    set: &SourceSet,
    query: &str,
    options: &SearchOptions,
) -> wefton_context_index::SearchResult {
    search(index, set, query, options).expect("search")
}
#[test]
fn u11_scores_f08() {
    let (set, ids) = corpus(false);
    let (other, _) = corpus(true);
    let (index, second) = (build(&set), build(&other));
    let cases: &[(&str, &[(usize, u64)])] = &[
        (
            "build failed",
            &[(1, 292856), (6, 117776), (0, 97851), (5, 75010)],
        ),
        (
            "cache directory",
            &[(1, 292856), (6, 86187), (5, 75010), (2, 61678)],
        ),
        ("快取目錄", &[(4, 458752), (5, 124338)]),
        ("load_config", &[(2, 412464)]),
        (
            "建置 build",
            &[(4, 167207), (6, 117776), (0, 97851), (1, 90692), (5, 75010)],
        ),
    ];
    for (query, expected) in cases {
        let result = run(&index, &set, query, &SearchOptions::default());
        assert_eq!(
            result,
            run(&second, &other, query, &SearchOptions::default())
        );
        assert_eq!(result.status(), SearchStatus::Hits);
        assert_eq!(result.total_matches() as usize, expected.len());
        assert_eq!(result.hits().len(), expected.len());
        for (hit, (i, score)) in result.hits().iter().zip(*expected) {
            assert_eq!(hit.reference.id, ids[*i]);
            assert_eq!(hit.score, *score);
        }
    }
    for (text, query, last) in [
        ("甲乙丙丁戊己", "戊己", 17),
        ("abcdefghijklmnopq", "abcdefghijklmnopq", 16),
    ] {
        let mut one = SourceSet::new();
        let id = add(&mut one, SourceKind::Message, text, None);
        let index = Index::build(
            &one,
            &BuildOptions {
                passage_max_bytes: 16,
            },
        )
        .expect("index");
        let result = run(&index, &one, query, &SearchOptions::default());
        assert_eq!(result.status(), SearchStatus::Hits);
        assert_eq!(result.hits().len(), 1);
        assert_eq!(result.hits()[0].rank, 1);
        assert_eq!(result.hits()[0].reference.id, id);
        let expected_id = if last == 17 {
            "1ddeaeee022372b7f20bb0c2873b048fa063a56ea6e1e40344c010a4be64e1e8"
        } else {
            "918a954ac4dfb54ac39f068d9868227f69ab39bc362e2c9b0083bf6a109d6ad7"
        };
        assert_eq!(id.to_hex(), expected_id);
        assert_eq!(
            result.hits()[0].reference.range,
            Some(RefRange::Bytes { first: 0, last })
        );
        assert_eq!(result.hits()[0].score, 27199);
    }
}
#[test]
fn u11_tie() {
    let (set, ids) = corpus(false);
    let result = run(&build(&set), &set, "ping", &SearchOptions::default());
    let actual: Vec<_> = result
        .hits()
        .iter()
        .map(|h| (h.rank, h.reference.id, h.score))
        .collect();
    assert_eq!(actual, vec![(1, ids[9], 203515), (2, ids[8], 203515)]);
    let (reverse, _) = corpus(true);
    assert_eq!(
        result,
        run(
            &build(&reverse),
            &reverse,
            "ping",
            &SearchOptions::default()
        )
    );
}
#[test]
fn u11_filters() {
    let (set, ids) = corpus(false);
    let index = build(&set);
    let mut opts = SearchOptions {
        kinds: vec![SourceKind::CommandOutput],
        ..Default::default()
    };
    let result = run(&index, &set, "build", &opts);
    assert_eq!(result.hits().len(), 1);
    assert_eq!(
        (result.hits()[0].reference.id, result.hits()[0].score),
        (ids[1], 90692)
    );
    opts.kinds.clear();
    opts.labels.push(("stage".into(), "ci".into()));
    let result = run(&index, &set, "build", &opts);
    assert_eq!(
        result
            .hits()
            .iter()
            .map(|h| (h.reference.id, h.score))
            .collect::<Vec<_>>(),
        vec![(ids[6], 117776), (ids[1], 90692)]
    );
    opts.labels.push(("stage".into(), "dev".into()));
    assert_eq!(
        run(&index, &set, "build", &opts).status(),
        SearchStatus::NoMatch
    );
    opts.labels.clear();
    opts.kinds.push(SourceKind::Report);
    let result = run(&index, &set, "build", &opts);
    assert_eq!(
        (result.status(), result.total_matches(), result.rendered()),
        (SearchStatus::NoMatch, 0, "[no hits]\n")
    );
}
#[test]
fn u11_query_status() {
    let empty = SourceSet::new();
    let (set, _) = corpus(false);
    for sources in [&empty, &set] {
        let index = build(sources);
        for (query, status) in [
            ("", SearchStatus::EmptyQuery),
            (" ,.; ", SearchStatus::EmptyQuery),
            ("zzzqqq", SearchStatus::NoKnownToken),
        ] {
            assert_eq!(
                run(&index, sources, query, &SearchOptions::default()).status(),
                status
            );
        }
    }
    let mut zero_set = set.clone();
    let id = add(&mut zero_set, SourceKind::Message, "", None);
    let zero_index = build(&zero_set);
    assert_eq!(zero_index.sources().len(), 11);
    assert_eq!(zero_index.passages().len(), 10);
    let resolved = zero_set.resolve(&Reference::whole(id));
    assert!(matches!(resolved, Resolution::Bytes(bytes) if bytes.bytes.is_empty()));
    let mut punctuation = SourceSet::new();
    add(&mut punctuation, SourceKind::Message, "-- ,, ;;\n", None);
    let punctuation_index = build(&punctuation);
    assert!(punctuation_index.passages().is_empty());
    for (query, status, rendered) in [
        ("anything", SearchStatus::NoKnownToken, "[no hits]\n"),
        ("", SearchStatus::EmptyQuery, "[empty query]\n"),
        (" ,.; ", SearchStatus::EmptyQuery, "[empty query]\n"),
    ] {
        let r = run(
            &punctuation_index,
            &punctuation,
            query,
            &SearchOptions::default(),
        );
        assert_eq!((r.status(), r.rendered()), (status, rendered));
    }
    let mut invalid = SourceSet::new();
    invalid
        .insert(
            Source::new(
                SourceKind::Message,
                b"ok \xff\xfe word\n".to_vec(),
                Labels::default(),
            )
            .expect("source"),
        )
        .expect("insert");
    let invalid_index = build(&invalid);
    assert_eq!(
        run(&invalid_index, &invalid, "word", &SearchOptions::default())
            .hits()
            .len(),
        1
    );
    let zh = SearchOptions {
        lang: Lang::ZhHant,
        ..Default::default()
    };
    assert_eq!(
        run(&build(&empty), &empty, "", &zh).rendered(),
        "[查詢為空]\n"
    );
    assert_eq!(
        run(&build(&empty), &empty, "anything", &zh).rendered(),
        "[沒有符合的結果]\n"
    );
    let index = build(&set);
    assert_eq!(
        run(&index, &set, "ping", &SearchOptions::default()),
        run(&index, &set, "ping zzzqqq", &SearchOptions::default())
    );
}
#[test]
fn u11_term_cap_and_dedupe() {
    let mut set = SourceSet::new();
    add(&mut set, SourceKind::Message, "hello\n", None);
    let index = build(&set);
    let query = (1..=70)
        .map(|i| format!("t{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        run(&index, &set, &query, &SearchOptions::default()).query_terms_dropped(),
        6
    );
    assert_eq!(
        run(&index, &set, "hello", &SearchOptions::default()),
        run(&index, &set, "hello hello", &SearchOptions::default())
    );
}
fn reseal(bytes: &mut Vec<u8>) {
    bytes.truncate(bytes.len() - 32);
    let hash = Sha256::digest(&*bytes);
    bytes.extend_from_slice(&hash);
}
#[test]
fn u11_version_mismatch() {
    let mut set = SourceSet::new();
    add(&mut set, SourceKind::Message, "hi\n", None);
    let mut bytes = build(&set).to_canonical_bytes();
    bytes[5] = 2;
    reseal(&mut bytes);
    let index = Index::from_canonical_bytes(&bytes, &set).expect("decode");
    assert_eq!(
        search(&index, &set, "hi", &SearchOptions::default()),
        Err(SearchError::TokeniserVersionMismatch {
            index: 2,
            current: 1
        })
    );
}
#[test]
fn u11_source_unavailable() {
    let (set, _) = corpus(false);
    let index = build(&set);
    let missing = index.sources()[0].id;
    let mut partial = SourceSet::new();
    for source in set.iter().skip(1) {
        partial.insert(source.clone()).expect("insert");
    }
    assert_eq!(
        search(&index, &partial, "ping", &SearchOptions::default()),
        Err(SearchError::SourceUnavailable { id: missing })
    );
    assert_eq!(
        search(&index, &SourceSet::new(), "", &SearchOptions::default()),
        Err(SearchError::SourceUnavailable { id: missing })
    );
}
#[test]
fn u11_source_binding() {
    let mut set = SourceSet::new();
    add(&mut set, SourceKind::Message, "hi\n", None);
    let bytes = build(&set).to_canonical_bytes();
    let mut malformed = bytes.clone();
    malformed[92] = 1;
    malformed[100] = 0;
    reseal(&mut malformed);
    assert_eq!(
        Index::from_canonical_bytes(&malformed, &set),
        Err(DecodeError::Malformed {
            field: "passage_span"
        })
    );
    let index = Index::from_canonical_bytes(&bytes, &set).expect("decode");
    assert_eq!(
        run(&index, &set, "hi", &SearchOptions::default()).status(),
        SearchStatus::Hits
    );
    let mut mismatch = SourceSet::new();
    add(&mut mismatch, SourceKind::Report, "hi\n", None);
    assert_eq!(
        search(&index, &mismatch, "", &SearchOptions::default()),
        Err(SearchError::IndexContentMismatch)
    );
}
#[test]
fn u11_missing_source_precedes_metadata_mismatch() {
    let mut set = SourceSet::new();
    add(&mut set, SourceKind::Message, "hi\n", None);
    add(&mut set, SourceKind::Message, "bye\n", None);
    let index = build(&set);
    let first = set.iter().next().expect("first source");
    let mut partial = SourceSet::new();
    partial
        .insert(
            Source::new(
                SourceKind::Report,
                first.bytes().to_vec(),
                Labels::default(),
            )
            .expect("source"),
        )
        .expect("insert");
    assert_eq!(
        search(&index, &partial, "", &SearchOptions::default()),
        Err(SearchError::SourceUnavailable {
            id: index.sources()[1].id
        })
    );
}

#[test]
fn u11_option_errors() {
    let set = SourceSet::new();
    let index = build(&set);
    for given in [0, 51] {
        let options = SearchOptions {
            top_n: given,
            byte_budget: 127,
            ..Default::default()
        };
        assert_eq!(
            search(&index, &set, "", &options),
            Err(SearchError::TopNOutOfRange { given })
        );
    }
    for given in [127, 64001] {
        let options = SearchOptions {
            byte_budget: given,
            ..Default::default()
        };
        assert_eq!(
            search(&index, &set, "", &options),
            Err(SearchError::BudgetOutOfRange { given })
        );
    }
    let id = SourceId::of_bytes(b"");
    assert_eq!(
        SearchError::TopNOutOfRange { given: 0 }.code(),
        "top_n_out_of_range"
    );
    assert_eq!(
        SearchError::BudgetOutOfRange { given: 0 }.code(),
        "budget_out_of_range"
    );
    assert_eq!(
        SearchError::TokeniserVersionMismatch {
            index: 2,
            current: 1
        }
        .code(),
        "tokeniser_version_mismatch"
    );
    assert_eq!(
        SearchError::SourceUnavailable { id }.code(),
        "source_unavailable"
    );
    assert_eq!(
        SearchError::IndexContentMismatch.code(),
        "index_content_mismatch"
    );
}

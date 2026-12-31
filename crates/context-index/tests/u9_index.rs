use wefton_context_index::tokenise::tokenise;
use wefton_context_index::{
    BuildOptions, Index, IndexError, Labels, Passage, Posting, RefRange, Source, SourceId,
    SourceKind, SourceSet,
};

fn add(set: &mut SourceSet, kind: SourceKind, text: &str, stage: Option<&str>) {
    let pairs = stage
        .map(|value| vec![("stage".to_string(), value.to_string())])
        .unwrap_or_default();
    let labels = Labels::new(pairs).expect("valid labels");
    let source = Source::new(kind, text.as_bytes().to_vec(), labels).expect("valid source");
    set.insert(source).expect("source fits");
}

fn corpus() -> (SourceSet, Vec<SourceId>) {
    const DECISION: &str = "決定：使用 BM25 排序，不使用向量搜尋。\n";
    const REPORT: &str = "今日報告：建置失敗，快取目錄遺失。\n";
    const MESSAGE: &str = "請檢查 cache 目錄是否存在，並重新 build。\n";
    let mut set = SourceSet::new();
    let rows = [
        (
            SourceKind::Message,
            "Deploy the service after the build passes.\nThe build log is in the report.\n",
            Some("dev"),
        ),
        (
            SourceKind::CommandOutput,
            "error: build failed\nerror: cache directory missing\n",
            Some("ci"),
        ),
        (
            SourceKind::FilePart,
            "fn load_config() {\n    let cacheDir = read_dir(\"src/core/store.js\");\n}\n",
            None,
        ),
        (SourceKind::Decision, DECISION, None),
        (SourceKind::Report, REPORT, None),
        (SourceKind::Message, MESSAGE, None),
        (
            SourceKind::Message,
            "Cache the build output; the build is fast.\n",
            Some("ci"),
        ),
        (SourceKind::CommandOutput, "ok: tests passed\n", None),
        (SourceKind::Message, "ping pong\n", None),
        (SourceKind::CommandOutput, "pong ping\n", None),
    ];
    let mut ids = Vec::new();
    for (kind, text, stage) in rows {
        ids.push(SourceId::of_bytes(text.as_bytes()));
        add(&mut set, kind, text, stage);
    }
    (set, ids)
}
#[test]
fn u9_corpus_stats() {
    let (set, ids) = corpus();
    let index = Index::build(&set, &BuildOptions::default()).expect("index builds");
    assert_eq!(index.tokeniser_version(), 1);
    assert_eq!(index.passage_max_bytes(), 1024);
    assert_eq!(index.sources().len(), 10);
    assert_eq!(index.passages().len(), 10);
    assert_eq!(index.total_len(), 84);
    assert_eq!(index.term_count(), 64);
    let order = [9, 7, 4, 1, 6, 5, 2, 8, 0, 3];
    let lengths = [2, 3, 11, 7, 8, 11, 16, 2, 14, 10];
    for (ordinal, ((metadata, passage), (id_index, length))) in index
        .sources()
        .iter()
        .zip(index.passages())
        .zip(order.into_iter().zip(lengths))
        .enumerate()
    {
        assert_eq!(Some(&metadata.id), ids.get(id_index));
        assert_eq!(passage.token_len, length);
        assert_eq!(usize::try_from(passage.source_index), Ok(ordinal));
        let original = set.get(&metadata.id).expect("source exists");
        assert_eq!(&metadata.kind, original.kind());
        assert_eq!(&metadata.labels, original.labels());
        assert_eq!(metadata.byte_len, original.byte_len());
        assert_eq!(metadata.line_count, original.line_count());
    }
    for (term, pairs) in [
        ("build", &[(3, 1), (4, 2), (5, 1), (8, 2)][..]),
        ("cache", &[(3, 1), (4, 1), (5, 1), (6, 1)][..]),
        ("the", &[(4, 2), (8, 4)][..]),
    ] {
        let expected: Vec<_> = pairs
            .iter()
            .map(|&(passage, tf)| Posting { passage, tf })
            .collect();
        assert_eq!(index.postings(term), Some(expected.as_slice()));
    }
    assert_eq!(index.postings("nothing"), None);
}
#[test]
fn u9_crossing() {
    let cases: &[(&str, u64, &[&str], &str)] = &[
        (
            "甲乙丙丁戊己",
            17,
            &["甲乙", "乙丙", "丙丁", "丁戊", "戊己"],
            "戊己",
        ),
        (
            "abcdefghijklmnopq",
            16,
            &["abcdefghijklmnopq"],
            "abcdefghijklmnopq",
        ),
    ];
    for (text, last, expected, query) in cases {
        let mut set = SourceSet::new();
        add(&mut set, SourceKind::Message, text, None);
        let index = Index::build(
            &set,
            &BuildOptions {
                passage_max_bytes: 16,
            },
        )
        .expect("index builds");
        assert_eq!(tokenise(text), *expected);
        assert_eq!(index.term_count(), expected.len());
        let expected_id = match *text {
            "甲乙丙丁戊己" => {
                "1ddeaeee022372b7f20bb0c2873b048fa063a56ea6e1e40344c010a4be64e1e8"
            }
            _ => "918a954ac4dfb54ac39f068d9868227f69ab39bc362e2c9b0083bf6a109d6ad7",
        };
        assert_eq!(index.sources()[0].id.to_hex(), expected_id);
        assert_eq!(
            index.passages(),
            &[Passage {
                source_index: 0,
                range: RefRange::Bytes {
                    first: 0,
                    last: *last
                },
                first_byte: 0,
                last_byte: *last,
                token_len: u32::try_from(expected.len()).expect("fixture fits"),
            }]
        );
        for token in *expected {
            assert_eq!(
                index.postings(token),
                Some(&[Posting { passage: 0, tf: 1 }][..])
            );
        }
        assert_eq!(
            index.postings(query),
            Some(&[Posting { passage: 0, tf: 1 }][..])
        );
    }
}
#[test]
fn u9_zero_token_dropped() {
    for text in ["-- ,, ;;\n", "", " ,.; "] {
        let mut set = SourceSet::new();
        add(&mut set, SourceKind::Message, text, None);
        let index = Index::build(&set, &BuildOptions::default()).expect("index builds");
        assert_eq!(index.sources().len(), 1);
        assert!(index.passages().is_empty());
        assert_eq!(index.term_count(), 0);
        assert_eq!(index.total_len(), 0);
        assert_eq!(index.postings("anything"), None);
    }
    let (mut set, _) = corpus();
    add(&mut set, SourceKind::Message, "", None);
    let index = Index::build(&set, &BuildOptions::default()).expect("index builds");
    assert_eq!(index.sources().len(), 11);
    assert_eq!(index.passages().len(), 10);
    let index = Index::build(&SourceSet::new(), &BuildOptions::default()).expect("empty index");
    assert!(index.sources().is_empty());
    assert!(index.passages().is_empty());
    assert_eq!(index.term_count(), 0);
    assert_eq!(index.total_len(), 0);
}

#[test]
fn u9_options() {
    for passage_max_bytes in [16, 65_536] {
        let options = BuildOptions { passage_max_bytes };
        assert!(Index::build(&SourceSet::new(), &options).is_ok());
    }
    for given in [15, 65_537] {
        let options = BuildOptions {
            passage_max_bytes: given,
        };
        let error = Index::build(&SourceSet::new(), &options);
        assert_eq!(error, Err(IndexError::PassageSizeOutOfRange { given }));
    }
}

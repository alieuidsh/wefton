use wefton_context_index::{
    BuildOptions, Index, Labels, Lang, RefRange, SearchOptions, SearchResult, SearchStatus, Source,
    SourceKind, SourceSet, search,
};

fn fixture(rows: Vec<Vec<u8>>, size: u32) -> (SourceSet, Index) {
    let mut set = SourceSet::new();
    for bytes in rows {
        let source = Source::new(SourceKind::Message, bytes, Labels::default()).expect("source");
        set.insert(source).expect("insert");
    }
    let index = Index::build(
        &set,
        &BuildOptions {
            passage_max_bytes: size,
        },
    )
    .expect("index");
    (set, index)
}
fn run(set: &SourceSet, index: &Index, query: &str, budget: u32, lang: Lang) -> SearchResult {
    search(
        index,
        set,
        query,
        &SearchOptions {
            byte_budget: budget,
            lang,
            ..Default::default()
        },
    )
    .expect("search")
}
fn rows() -> Vec<u8> {
    (1..=12)
        .map(|i| match i {
            6 | 11 => format!("row {i} needle\n"),
            _ => format!("row {i}\n"),
        })
        .collect::<String>()
        .into_bytes()
}
fn messages() -> Vec<Vec<u8>> {
    (1..=8)
        .map(|i| format!("msg {i} alpha\n").into_bytes())
        .collect()
}
#[test]
fn u12_snippet_budgets() {
    let (set, index) = fixture(vec![rows()], 1024);
    let header = concat!(
        "#1 ref:e7394742373a715f2dff15f07c667676a9b109b40dd1ea595bfa5921d834e2f5",
        "#L1-12 score=37398\n",
    );
    let full = concat!(
        "[... lines omitted: 4]\nrow 5\nrow 6 needle\nrow 7\n",
        "[... lines omitted: 2]\nrow 10\nrow 11 needle\nrow 12\n",
    );
    let one = "[... lines omitted: 4]\nrow 5\nrow 6 needle\nrow 7\n[... lines omitted: 5]\n";
    let tight = "[... lines omitted: 5]\nrow 6 needle\n[... lines omitted: 6]\n";
    let minimum = "[... lines omitted: 12]\n";
    for (budget, snippet, len) in [
        (4000, full, 189),
        (189, full, 189),
        (188, one, 161),
        (161, one, 161),
        (160, tight, 149),
        (149, tight, 149),
        (148, minimum, 114),
        (128, minimum, 114),
    ] {
        let result = run(&set, &index, "needle", budget, Lang::En);
        assert_eq!(result.rendered(), format!("{header}{snippet}"));
        assert_eq!(result.rendered().len(), len);
        assert_eq!(result.hits()[0].snippet, snippet);
    }
    let (set, index) = fixture(vec![b"a\n".repeat(32_768)], 65_536);
    for (lang, budget, shown, omitted) in [
        (Lang::En, 128, 4, 32764),
        (Lang::ZhHant, 128, 6, 32762),
        (Lang::En, 1000, 440, 32328),
        (Lang::ZhHant, 1000, 442, 32326),
    ] {
        let mark = match lang {
            Lang::En => format!("[... lines omitted: {omitted}]\n"),
            Lang::ZhHant => format!("[... 省略 {omitted} 行]\n"),
        };
        let result = run(&set, &index, "a", budget, lang);
        assert!(result.rendered().len() <= budget as usize);
        assert_eq!(result.rendered().len(), budget as usize);
        let header = concat!(
            "#1 ref:a69e7b0d3d320501a67b7d4e9688cf89dcf582b5fe9014aac352da89e5e4194a",
            "#L1-32768 score=59835\n",
        );
        assert_eq!(result.rendered().lines().next(), header.lines().next());
        assert_eq!(
            result.hits()[0].snippet,
            format!("{}{mark}", "a\n".repeat(shown))
        );
    }
}
#[test]
fn u12_later_match_can_remove_an_unaffordable_trailing_marker() {
    let bytes = b"needle xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n\nneedle";
    let (set, index) = fixture(vec![bytes.to_vec()], 1024);
    let full = run(&set, &index, "needle", 4000, Lang::En);
    let exact = u32::try_from(full.rendered().len()).expect("budget");
    let result = run(&set, &index, "needle", exact, Lang::En);
    assert_eq!(
        result.hits()[0].snippet.as_bytes(),
        [bytes.as_slice(), b"\n"].concat()
    );
    assert_eq!(result.rendered().len(), exact as usize);
}

#[test]
fn u12_not_shown() {
    let (set, index) = fixture(messages(), 1024);
    let expected = concat!(
        "#1 ref:09c9c29fde1254061c30c4e2a8cd63bba434d889d57ec32ac05e7515145536c8#L1-1 score=5404\n",
        "msg 6 alpha\n",
        "#2 ref:0b1185f313ec03aee4c1929018520ec52bf65dae343da742d8de9699fe310463#L1-1 score=5404\n",
        "msg 5 alpha\n[... hits not shown (byte budget): 3]\n",
    );
    let result = run(&set, &index, "alpha", 300, Lang::En);
    assert_eq!(result.rendered(), expected);
    assert_eq!((result.rendered().len(), result.not_shown()), (238, 3));
    let result = run(&set, &index, "alpha", 128, Lang::En);
    assert_eq!(result.rendered(), "[... hits not shown (byte budget): 5]\n");
    assert_eq!(result.not_shown(), 5);
    let ids = [
        (
            6,
            "09c9c29fde1254061c30c4e2a8cd63bba434d889d57ec32ac05e7515145536c8",
        ),
        (
            5,
            "0b1185f313ec03aee4c1929018520ec52bf65dae343da742d8de9699fe310463",
        ),
        (
            4,
            "34a5433d0706f6740afc46fc7578576b0003476e8461c2f6a6b78768c0860a22",
        ),
        (
            8,
            "42e0945e6a4431d6c8146199480e39c6375249c05d212493926bf980bbc10af4",
        ),
        (
            2,
            "59fa30360d43512ff6bc265d8e233cf84783076e1dcb24ff5a311c423bbfd0d3",
        ),
    ];
    let expected_hits: Vec<String> = ids
        .iter()
        .enumerate()
        .map(|(rank, (number, id))| {
            format!(
                "#{} ref:{id}#L1-1 score=5404\nmsg {number} alpha\n",
                rank + 1
            )
        })
        .collect();
    let result = run(&set, &index, "alpha", 4000, Lang::En);
    assert_eq!(result.rendered(), expected_hits.concat());
    assert_eq!((result.rendered().len(), result.not_shown()), (500, 0));
    let options = SearchOptions {
        top_n: 3,
        ..Default::default()
    };
    let result = search(&index, &set, "alpha", &options).expect("search");
    assert_eq!(result.rendered(), expected_hits[..3].concat());
    assert_eq!(result.rendered().len(), 300);
    assert_eq!(
        (
            result.hits().len(),
            result.total_matches(),
            result.not_shown()
        ),
        (3, 8, 0)
    );
}
#[test]
fn u12_zh() {
    let (set, index) = fixture(messages(), 1024);
    let result = run(&set, &index, "alpha", 300, Lang::ZhHant);
    let expected = concat!(
        "#1 ref:09c9c29fde1254061c30c4e2a8cd63bba434d889d57ec32ac05e7515145536c8#L1-1 score=5404\n",
        "msg 6 alpha\n",
        "#2 ref:0b1185f313ec03aee4c1929018520ec52bf65dae343da742d8de9699fe310463#L1-1 score=5404\n",
        "msg 5 alpha\n[... 另有 3 筆結果未顯示（位元組預算）]\n",
    );
    assert_eq!(result.rendered(), expected);
    let (set, index) = fixture(vec![rows()], 1024);
    let result = run(&set, &index, "needle", 4000, Lang::ZhHant);
    let header = concat!(
        "#1 ref:e7394742373a715f2dff15f07c667676a9b109b40dd1ea595bfa5921d834e2f5",
        "#L1-12 score=37398\n",
    );
    let snippet = concat!(
        "[... 省略 4 行]\nrow 5\nrow 6 needle\nrow 7\n",
        "[... 省略 2 行]\nrow 10\nrow 11 needle\nrow 12\n",
    );
    assert_eq!(result.rendered(), format!("{header}{snippet}"));
    for (budget, expected, length) in [
        (188, snippet, 181),
        (
            160,
            "[... 省略 4 行]\nrow 5\nrow 6 needle\nrow 7\n[... 省略 5 行]\n",
            153,
        ),
        (148, "[... 省略 5 行]\nrow 6 needle\n[... 省略 6 行]\n", 141),
        (140, "[... 省略 12 行]\n", 110),
    ] {
        let result = run(&set, &index, "needle", budget, Lang::ZhHant);
        assert_eq!(result.rendered(), format!("{header}{expected}"));
        assert_eq!(result.rendered().len(), length);
    }
}
#[test]
fn u12_never_exceeds() {
    let (set, index) = fixture(messages(), 1024);
    let corpus = [
        "Deploy the service after the build passes.\nThe build log is in the report.\n",
        "error: build failed\nerror: cache directory missing\n",
        "fn load_config() {\n    let cacheDir = read_dir(\"src/core/store.js\");\n}\n",
        "決定：使用 BM25 排序，不使用向量搜尋。\n",
        "今日報告：建置失敗，快取目錄遺失。\n",
        "請檢查 cache 目錄是否存在，並重新 build。\n",
        "Cache the build output; the build is fast.\n",
        "ok: tests passed\n",
        "ping pong\n",
        "pong ping\n",
    ];
    let corpus = corpus.iter().map(|s| s.as_bytes().to_vec()).collect();
    let (other, other_index) = fixture(corpus, 1024);
    let load = concat!(
        "#1 ref:72b6332b588863aca187e5c9e88413ea2364e6a178962640e4e421542a3b833f",
        "#L1-3 score=412464\n",
        "fn load_config() {\n    let cacheDir = read_dir(\"src/core/store.js\");\n",
        "[... lines omitted: 1]\n",
    );
    let build = concat!(
        "#1 ref:53f03ee1820ed7e01ceac4d33fdf6bfba2eb26e5533c8dbe2cd39e4a1b99bf56",
        "#L1-2 score=292856\n",
        "error: build failed\nerror: cache directory missing\n",
        "#2 ref:5fd236db4d0bc8ad318357e55b317e35590080277a1c347d7c70ffce446db693",
        "#L1-1 score=117776\n",
        "Cache the build output; the build is fast.\n",
        "#3 ref:bbdece98cbd7d23be779dcc0c0d3073f2e2a70c7173aeae432681abea4578925",
        "#L1-2 score=97851\n",
        "Deploy the service after the build passes.\nThe build log is in the report.\n",
        "#4 ref:6ab36f80cfbbaf9e30f0ab7f0d9ef7bc2b1427fc187757d306d8302a7cfa29bf",
        "#L1-1 score=75010\n",
        "請檢查 cache 目錄是否存在，並重新 build。\n",
    );
    for (query, expected) in [("load_config", load), ("build failed", build)] {
        assert_eq!(
            run(&other, &other_index, query, 4000, Lang::En).rendered(),
            expected
        );
    }
    for budget in 128..=700 {
        for query in [
            "build failed",
            "cache directory",
            "快取目錄",
            "load_config",
            "建置 build",
        ] {
            let result = run(&other, &other_index, query, budget, Lang::En);
            assert!(result.rendered().len() <= budget as usize);
            assert_eq!(
                result.hits().len() + result.not_shown() as usize,
                result.total_matches().min(5) as usize
            );
        }
        for lang in [Lang::En, Lang::ZhHant] {
            let result = run(&set, &index, "alpha", budget, lang);
            assert!(result.rendered().len() <= budget as usize);
            assert_eq!(result.hits().len() + result.not_shown() as usize, 5);
        }
    }
}
#[test]
fn u12_status_lines() {
    let (set, index) = fixture(Vec::new(), 1024);
    for (lang, empty, missing) in [
        (Lang::En, "[empty query]\n", "[no hits]\n"),
        (Lang::ZhHant, "[查詢為空]\n", "[沒有符合的結果]\n"),
    ] {
        assert_eq!(run(&set, &index, "", 128, lang).rendered(), empty);
        assert_eq!(run(&set, &index, " ,.; ", 128, lang).rendered(), empty);
        assert_eq!(run(&set, &index, "anything", 128, lang).rendered(), missing);
        let (set, index) = fixture(vec![b"hello\n".to_vec()], 1024);
        let options = SearchOptions {
            kinds: vec![SourceKind::Report],
            lang,
            ..Default::default()
        };
        let result = search(&index, &set, "hello", &options).expect("search");
        assert_eq!(result.status(), SearchStatus::NoMatch);
        assert_eq!(result.rendered(), missing);
    }
}
#[test]
fn u12_invalid_utf8_snippet() {
    let (set, index) = fixture(vec![b"ok \xff\xfe word\n".to_vec()], 1024);
    let result = run(&set, &index, "word", 4000, Lang::En);
    assert_eq!(
        result.hits()[0].snippet.as_bytes(),
        b"ok \xef\xbf\xbd\xef\xbf\xbd word\n"
    );
}
#[test]
fn u12_byte_piece_hit() {
    let (set, index) = fixture(vec![b"abcdefghijklmnop qrstuvwxyz\n".to_vec()], 16);
    let header = concat!(
        "#1 ref:0e66b639afdbaa295b3a6799377577fd90c364ff4b48837c128e93ee9228f0ba",
        "#B0-15 score=65536\n",
    );
    for (budget, snippet) in [
        (4000, "abcdefghijklmnop\n[... bytes omitted: 11]\n"),
        (128, "[... bytes omitted: 27]\n"),
    ] {
        let result = run(&set, &index, "abcdefghijklmnop", budget, Lang::En);
        assert_eq!(result.rendered(), format!("{header}{snippet}"));
    }
    for (budget, snippet) in [
        (4000, "abcdefghijklmnop\n[... 省略 11 位元組]\n"),
        (128, "[... 省略 27 位元組]\n"),
    ] {
        let result = run(&set, &index, "abcdefghijklmnop", budget, Lang::ZhHant);
        assert_eq!(result.rendered(), format!("{header}{snippet}"));
    }
    for (lang, before, after) in [
        (
            Lang::En,
            "[... bytes omitted: 16]\n",
            "[... bytes omitted: 0]\n",
        ),
        (
            Lang::ZhHant,
            "[... 省略 16 位元組]\n",
            "[... 省略 0 位元組]\n",
        ),
    ] {
        let result = run(&set, &index, "qrstuvwxyz", 4000, lang);
        let expected = concat!(
            "#1 ref:0e66b639afdbaa295b3a6799377577fd90c364ff4b48837c128e93ee9228f0ba",
            "#B16-27 score=65536\n",
        );
        assert_eq!(
            result.rendered(),
            format!("{expected}{before} qrstuvwxyz\n{after}")
        );
    }
    let long = "a".repeat(40);
    let (set, index) = fixture(vec![format!("{long}\n").into_bytes()], 16);
    let header = concat!(
        "#1 ref:5a84b79716842f146f7533d890cc7308cad7b21abdc29c1852c6b3bb8ad66672",
        "#B0-39 score=27199\n",
    );
    for (lang, cut) in [
        (Lang::En, "[... bytes omitted: 0]\n"),
        (Lang::ZhHant, "[... 省略 0 位元組]\n"),
    ] {
        assert_eq!(
            run(&set, &index, &"a".repeat(16), 4000, lang).status(),
            SearchStatus::NoKnownToken
        );
        let result = run(&set, &index, &long, 4000, lang);
        assert_eq!(result.rendered(), format!("{header}{long}\n{cut}"));
    }
    let text = format!("{}needle {}\n", "x ".repeat(750), "y ".repeat(746));
    assert_eq!(text.len(), 3000);
    let (set, index) = fixture(vec![text.as_bytes().to_vec()], 16);
    for lang in [Lang::En, Lang::ZhHant] {
        let minimal = run(&set, &index, "needle", 128, lang);
        let expected = match lang {
            Lang::En => "[... bytes omitted: 2999]\n",
            Lang::ZhHant => "[... 省略 2999 位元組]\n",
        };
        assert_eq!(minimal.hits()[0].snippet, expected);
        let result = run(&set, &index, "needle", 4000, lang);
        let hit = &result.hits()[0];
        let Some(RefRange::Bytes { first, last }) = hit.reference.range else {
            panic!("expected byte piece");
        };
        let (first, end) = (first as usize, last as usize + 1);
        let (before, after) = match lang {
            Lang::En => (
                format!("[... bytes omitted: {first}]\n"),
                format!("[... bytes omitted: {}]\n", 2999 - end),
            ),
            Lang::ZhHant => (
                format!("[... 省略 {first} 位元組]\n"),
                format!("[... 省略 {} 位元組]\n", 2999 - end),
            ),
        };
        assert_eq!(
            hit.snippet,
            format!("{before}{}\n{after}", &text[first..end])
        );
    }
}

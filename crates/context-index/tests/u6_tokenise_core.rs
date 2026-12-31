use wefton_context_index::tokenise::tokenise;

#[test]
fn u6_cjk_mixed_width() {
    let cases: &[(&str, &[&str])] = &[
        (
            "今天的建置失敗了，請檢查快取目錄。",
            &[
                "今天", "天的", "的建", "建置", "置失", "失敗", "敗了", "請檢", "檢查", "查快",
                "快取", "取目", "目錄",
            ],
        ),
        (
            "用Amber開發Core應用程式",
            &["用", "amber", "開發", "core", "應用", "用程", "程式"],
        ),
        (
            "ＨＥＬＬＯ　版本２　ＡＢＣ１２３",
            &["hello", "版本", "2", "abc123"],
        ),
        ("鍵", &["鍵"]),
        ("我的 鍵", &["我的", "鍵"]),
        ("ﾃｽﾄ", &["テス", "スト"]),
        ("テスト한국어", &["テス", "スト", "ト한", "한국", "국어"]),
        ("ひらがな", &["ひら", "らが", "がな"]),
        ("行1\n行2", &["行", "1", "行", "2"]),
        ("a・b", &["a", "b"]),
        ("甲々乙", &["甲", "乙"]),
        ("甲〇乙", &["甲", "乙"]),
    ];
    for (input, expected) in cases {
        assert_eq!(tokenise(input), *expected, "{input:?}");
    }
}

#[test]
fn u6_class_edges() {
    let cases: &[(&str, &[&str])] = &[
        ("\u{4dbf}", &["\u{4dbf}"]),
        ("\u{4dc0}", &[]),
        ("\u{9fff}", &["\u{9fff}"]),
        ("\u{a000}", &["ꀀ"]),
        ("\u{ac00}", &["\u{ac00}"]),
        ("\u{d7a3}", &["\u{d7a3}"]),
        ("\u{d7a4}", &[]),
        ("\u{3096}", &["\u{3096}"]),
        ("\u{3097}", &[]),
        ("\u{30fb}", &[]),
        ("\u{30fc}", &["\u{30fc}"]),
        ("甲々乙", &["甲", "乙"]),
        ("甲〇乙", &["甲", "乙"]),
    ];
    for (input, expected) in cases {
        assert_eq!(tokenise(input), *expected, "{input:?}");
    }
}

#[test]
fn u6_cap() {
    assert_eq!(tokenise(&"a".repeat(70)), vec!["a".repeat(64)]);
    assert_eq!(tokenise(&"快".repeat(200)), vec!["快快"; 199]);
    assert_eq!(tokenise(&"İ".repeat(33)), vec!["i\u{307}".repeat(32)]);
}

#[test]
fn u6_per_line() {
    assert_eq!(tokenise("e\n\u{301}"), vec!["e"]);
}

#[test]
fn u6_separators_only() {
    assert!(tokenise("\0\r\t ,.;").is_empty());
}

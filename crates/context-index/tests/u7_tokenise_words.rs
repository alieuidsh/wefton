use wefton_context_index::tokenise::tokenise;

#[test]
fn u7_english() {
    let cases: &[(&str, &[&str])] = &[
        (
            "The quick brown fox, jumps over 3 lazy dogs.",
            &[
                "the", "quick", "brown", "fox", "jumps", "over", "3", "lazy", "dogs",
            ],
        ),
        ("end. Next", &["end", "next"]),
        ("ﬁle Straße", &["file", "straße"]),
        ("cafe\u{301}", &["café"]),
        ("", &[]),
        (" ,.; ", &[]),
        ("\n\n", &[]),
    ];
    for (input, expected) in cases {
        assert_eq!(tokenise(input), *expected, "{input:?}");
    }
    assert_eq!(tokenise(&"a".repeat(70)), vec!["a".repeat(64)]);
}

#[test]
fn u7_identifiers() {
    let cases: &[(&str, &[&str])] = &[
        (
            "snake_case_name",
            &["snake_case_name", "snake", "case", "name"],
        ),
        ("camelCaseName", &["camelcasename", "camel", "case", "name"]),
        (
            "src/core/store.js",
            &["src/core/store.js", "src", "core", "store", "js"],
        ),
        ("v1.2.3", &["v1.2.3", "v1", "2", "3"]),
        ("XmlHttpThing", &["xmlhttpthing", "xml", "http", "thing"]),
        ("base64Encode", &["base64encode", "base64", "encode"]),
        ("__init__", &["init"]),
        ("e.g.", &["e.g", "e", "g"]),
        (
            "C:\\dir\\file.TXT",
            &["c", "dir\\file.txt", "dir", "file", "txt"],
        ),
        ("one__one", &["one__one", "one", "one"]),
        ("HTTPServer", &["httpserver", "http", "server"]),
        ("a1B", &["a1b", "a1", "b"]),
        ("foo123bar", &["foo123bar"]),
        ("_--", &[]),
    ];
    for (input, expected) in cases {
        assert_eq!(tokenise(input), *expected, "{input:?}");
    }
    let long = format!("{}-X", "a".repeat(70));
    assert_eq!(
        tokenise(&long),
        vec!["a".repeat(64), "a".repeat(64), "x".into()]
    );
}

#[test]
fn u7_no_stopwords() {
    assert_eq!(tokenise("the"), vec!["the"]);
}

#[test]
fn u7_deterministic() {
    let mut state = 0x4d59_5df4_d0f3_3173_u64;
    for _ in 0..1000 {
        let mut input = String::new();
        for _ in 0..64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let c = match state % 12 {
                0 => '_',
                1 => '-',
                2 => '.',
                3 => ' ',
                4 => '快',
                5 => '取',
                6 => '語',
                7 => char::from(b'0' + (state % 10) as u8),
                8 | 9 => char::from(b'A' + (state % 26) as u8),
                _ => char::from(b'a' + (state % 26) as u8),
            };
            input.push(c);
        }
        assert_eq!(tokenise(&input), tokenise(&input));
    }
}

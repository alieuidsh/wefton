use std::collections::BTreeMap;
use wefton_setup_rules::i18n::{
    CatalogParity, SetupCatalog, SetupLanguage, catalog_parity, has_key_parity,
    language_for_locale, safety_text, setup_text,
};

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
fn keys(names: &[&str]) -> BTreeMap<String, String> {
    names
        .iter()
        .map(|k| (k.to_string(), format!("text {k}")))
        .collect()
}
fn catalog(en: &[&str], zh_tw: &[&str]) -> SetupCatalog {
    SetupCatalog {
        en: keys(en),
        zh_tw: keys(zh_tw),
    }
}
fn lang_name(lang: SetupLanguage) -> &'static str {
    match lang {
        SetupLanguage::En => "En",
        SetupLanguage::ZhTw => "ZhTw",
    }
}
fn text_catalog() -> SetupCatalog {
    SetupCatalog {
        en: map(&[("k", "English")]),
        zh_tw: map(&[("k", "中文")]),
    }
}
const GUARD_EN: &str = "{folder} is synced by {tool}; move the folder.";
const GUARD_ZH: &str = "{folder} 由 {tool} 同步；請移動資料夾。";
fn guard_catalog() -> SetupCatalog {
    SetupCatalog {
        en: map(&[("safety.syncedFolder", GUARD_EN)]),
        zh_tw: map(&[("safety.syncedFolder", GUARD_ZH)]),
    }
}

#[test]
fn m8_parity_true_for_equal_key_sets() {
    let c = catalog(&["a", "b", "c"], &["a", "b", "c"]);
    assert!(has_key_parity(&c));
    assert!(matches!(catalog_parity(&c), CatalogParity));
}

#[test]
fn m8_parity_false_when_zh_tw_lacks_a_key() {
    assert!(!has_key_parity(&catalog(&["a", "b", "c"], &["a", "b"])));
}

#[test]
fn m8_parity_false_when_en_lacks_a_key() {
    assert!(!has_key_parity(&catalog(&["a", "b"], &["a", "b", "d"])));
}

#[test]
fn m8_parity_is_computed_not_a_constant() {
    let mut c = catalog(&["a", "b", "c", "e"], &["a", "b", "c", "e"]);
    assert!(has_key_parity(&c));
    assert!(matches!(catalog_parity(&c), CatalogParity));
    c.zh_tw.remove("e");
    assert!(!has_key_parity(&c));
}

#[test]
fn m8_setup_text_returns_selected_language() {
    let c = text_catalog();
    assert_eq!(
        setup_text(&c, SetupLanguage::En, "k").as_deref(),
        Some("English")
    );
    assert_eq!(
        setup_text(&c, SetupLanguage::ZhTw, "k").as_deref(),
        Some("中文")
    );
}

#[test]
fn m8_setup_text_unknown_key_is_none() {
    let c = text_catalog();
    assert_eq!(setup_text(&c, SetupLanguage::En, "missing"), None);
    assert_eq!(setup_text(&c, SetupLanguage::ZhTw, "missing"), None);
}

#[test]
fn m8_safety_text_returns_localized_guard() {
    let c = guard_catalog();
    let en = safety_text(&c, SetupLanguage::En, "safety.syncedFolder");
    let zh = safety_text(&c, SetupLanguage::ZhTw, "safety.syncedFolder");
    assert_eq!(
        (en.as_deref(), zh.as_deref()),
        (Some(GUARD_EN), Some(GUARD_ZH))
    );
    for text in [en, zh].into_iter().flatten() {
        assert!(
            text.contains("{folder}") && text.contains("{tool}"),
            "{text}"
        );
    }
}

#[test]
fn m8_safety_text_unknown_key_is_none() {
    assert_eq!(
        safety_text(&guard_catalog(), SetupLanguage::En, "safety.unknownGuard"),
        None
    );
}

#[test]
fn f1_language_for_locale_zh_tw_forms() {
    assert_eq!(lang_name(language_for_locale("zh_TW.UTF-8")), "ZhTw");
    assert_eq!(lang_name(language_for_locale("zh-TW")), "ZhTw");
}

#[test]
fn f1_language_for_locale_hant_tw() {
    assert_eq!(lang_name(language_for_locale("zh-Hant-TW")), "ZhTw");
}

#[test]
fn f1_language_for_locale_en() {
    assert_eq!(lang_name(language_for_locale("en")), "En");
}

#[test]
fn f1_language_for_locale_unknown_tag_is_english() {
    assert_eq!(lang_name(language_for_locale("xx")), "En");
}

#[test]
fn f1_language_for_locale_other_locales_are_english() {
    for locale in ["ja_JP.UTF-8", "zh_CN.UTF-8", "ar", "fr", "C"] {
        assert_eq!(lang_name(language_for_locale(locale)), "En", "{locale}");
    }
}

#[test]
fn edge_parity_over_edge_catalogs() {
    let cases = [
        (
            SetupCatalog {
                en: map(&[("a", "")]),
                zh_tw: map(&[("a", "")]),
            },
            true,
        ),
        (catalog(&[], &[]), true),
        (catalog(&[" "], &[" "]), true),
        (catalog(&["鍵"], &["鍵"]), true),
        (catalog(&[" "], &["  "]), false),
    ];
    for (c, same) in cases {
        assert_eq!(has_key_parity(&c), same);
        assert!(matches!(catalog_parity(&c), CatalogParity));
    }
    for (en, zh) in [
        (&["a", "b", "c"][..], &["a", "b"][..]),
        (&["a", "b"][..], &["a", "b", "d"][..]),
    ] {
        assert!(matches!(catalog_parity(&catalog(en, zh)), CatalogParity));
    }
}

#[test]
fn edge_text_lookup_edge_keys() {
    let c = SetupCatalog {
        en: map(&[
            ("鍵", "value"),
            ("only.en", "English only"),
            ("blank", " "),
            ("empty", ""),
        ]),
        zh_tw: map(&[("鍵", "值"), ("blank", " "), ("empty", "")]),
    };
    for lookup in [setup_text, safety_text] {
        assert_eq!(lookup(&c, SetupLanguage::En, ""), None);
        assert_eq!(lookup(&c, SetupLanguage::En, " "), None);
        assert_eq!(lookup(&c, SetupLanguage::ZhTw, "鍵").as_deref(), Some("值"));
        assert_eq!(
            lookup(&c, SetupLanguage::ZhTw, "only.en").as_deref(),
            Some("English only")
        );
        assert_eq!(lookup(&c, SetupLanguage::En, "blank").as_deref(), Some(" "));
        assert_eq!(
            lookup(&c, SetupLanguage::ZhTw, "empty").as_deref(),
            Some("")
        );
        assert_eq!(lookup(&catalog(&[], &[]), SetupLanguage::ZhTw, "鍵"), None);
    }
}

#[test]
fn edge_language_for_locale_edge_text() {
    let cases = [
        ("", "En"),
        ("   ", "En"),
        ("中文", "En"),
        ("ZH_tw", "ZhTw"),
        ("zh-hant-tw.Big5", "ZhTw"),
        ("zh-TW-x-private", "ZhTw"),
        ("en-US", "En"),
        ("zh", "En"),
    ];
    for (locale, want) in cases {
        assert_eq!(lang_name(language_for_locale(locale)), want, "{locale:?}");
    }
}

mod engine_edge {
    use std::path::{Path, PathBuf};
    use wefton_feature_ports::setup::SetupScreen as Screen;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_setup_rules::engine::{
        FieldError, SetupAnswers, SetupChoices, SetupEngineResult, SetupEvaluationInput,
        SetupStatus, evaluate_setup, setup_defaults, validate_answers,
    };
    use wefton_setup_rules::i18n::SetupLanguage;

    const COMPLETE: &str = "useDefaults=true;environmentReady=true;skillsTarget=skip;\
                            loginRuntimes=[];sandbox=@sandbox.json;confirm=true";
    const VARIANTS: &str = "variant:[plain|browser|desktop]";

    fn abs() -> PathBuf {
        std::env::temp_dir().join("wefton-c3a-edge")
    }
    fn at(rest: &str) -> String {
        abs().join(rest).to_string_lossy().into_owned()
    }
    fn s(v: &str) -> JsonValue {
        JsonValue::String(v.to_string())
    }
    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }
    fn list(items: &[&str]) -> JsonValue {
        JsonValue::Array(items.iter().map(|i| s(i)).collect())
    }

    fn ans(spec: &str) -> JsonValue {
        let value = |v: &str| match v {
            "true" | "false" => JsonValue::Bool(v == "true"),
            _ if v.starts_with('#') => match v[1..].parse::<i64>() {
                Ok(x) => JsonValue::Number(JsonNumber::Signed(x)),
                Err(e) => panic!("bad number {v}: {e}"),
            },
            _ if v.starts_with('[') => {
                let inner = v.trim_start_matches('[').trim_end_matches(']');
                JsonValue::Array(inner.split(',').filter(|i| !i.is_empty()).map(s).collect())
            }
            _ => s(&v.strip_prefix('@').map_or(v.to_string(), at)),
        };
        let pair = |p: &str| match p.split_once('=') {
            Some((k, v)) => (k.to_string(), value(v)),
            None => panic!("bad pair {p}"),
        };
        JsonValue::Object(
            spec.split(';')
                .filter(|p| !p.is_empty())
                .map(pair)
                .collect(),
        )
    }
    fn with(mut answers: JsonValue, key: &str, value: JsonValue) -> JsonValue {
        if let JsonValue::Object(map) = &mut answers {
            map.insert(key.to_string(), value);
        }
        answers
    }
    fn choices(variant: &[&str], runtime: &[&str]) -> SetupChoices {
        let e = Vec::new;
        SetupChoices {
            data_dir: e(),
            sandbox: e(),
            runtime: strs(runtime),
            variant: strs(variant),
            review: strs(&["on", "off"]),
            allow_api_key_models: strs(&["on", "off"]),
            search_by_meaning: vec!["on".into(), "off".into()],
        }
    }
    fn errs(errors: &[FieldError]) -> String {
        let mut out: Vec<String> = errors
            .iter()
            .map(|e| {
                assert!(!e.code.is_empty(), "empty code for {}", e.field_id);
                format!("{}:[{}]", e.field_id, e.allowed_values.join("|"))
            })
            .collect();
        out.sort();
        out.join(",")
    }
    fn check_with(answers: &JsonValue, c: &SetupChoices) -> String {
        errs(&validate_answers(answers, c))
    }
    fn check(answers: &JsonValue) -> String {
        check_with(answers, &choices(&["plain", "browser", "desktop"], &[]))
    }
    fn input(answers: JsonValue, signed: &[&str], offered: &[&str]) -> SetupEvaluationInput {
        SetupEvaluationInput {
            answers,
            defaults: setup_defaults(&abs().join("data"), signed.first().copied()),
            signed_in_runtimes: strs(signed),
            offered_runtimes: strs(offered),
            meaning_machine: None,
        }
    }
    fn run(i: &SetupEvaluationInput, screen: Screen, lang: SetupLanguage) -> SetupEngineResult {
        match evaluate_setup(i, screen, lang) {
            Ok(r) => r,
            Err(e) => panic!("evaluate_setup failed: {}", e.message),
        }
    }
    fn eval(i: &SetupEvaluationInput) -> SetupEngineResult {
        run(i, Screen::Setting, SetupLanguage::En)
    }
    fn summary(r: &SetupEngineResult) -> String {
        let status = match r.status {
            SetupStatus::Questions => "Questions",
            SetupStatus::Invalid => "Invalid",
            SetupStatus::Cancelled => "Cancelled",
            SetupStatus::Blocked => "Blocked",
            SetupStatus::PreparationRequired => "PreparationRequired",
            SetupStatus::ConfirmationRequired => "ConfirmationRequired",
            SetupStatus::Confirm => "Confirm",
            SetupStatus::Ready => "Ready",
        };
        let e = errs(&r.field_errors);
        let e = if e.is_empty() { "-".to_string() } else { e };
        format!("{status} {e} w{}", r.writes.len())
    }
    fn path_of_len(units: usize) -> String {
        let root = at("").trim_end_matches(['/', '\\']).to_string() + "/";
        root.clone() + &"a".repeat(units - root.encode_utf16().count())
    }

    #[test]
    fn edge_setup_defaults_keep_any_path_text() {
        for dir in ["", "   ", "資料"] {
            let d = setup_defaults(Path::new(dir), None);
            assert_eq!(d.data_dir.as_deref(), Some(dir));
            let sandbox = Path::new(dir).join("sandbox.json");
            assert_eq!(d.sandbox, Some(sandbox.to_string_lossy().into_owned()));
        }
    }

    #[test]
    fn edge_setup_defaults_keep_offered_text() {
        for id in ["", "  ", "no.such.runtime", "執行器"] {
            assert_eq!(
                setup_defaults(&abs(), Some(id)).runtime.as_deref(),
                Some(id)
            );
        }
        assert_eq!(setup_defaults(&abs(), None).runtime, None);
    }

    #[test]
    fn edge_validate_answers_accepts_empty_and_valid_values() {
        assert_eq!(check(&ans("")), "");
        let answers = ans("runtime=github.copilot;confirm=true;loginRuntimes=[]");
        assert_eq!(check_with(&answers, &choices(&[], &["github.copilot"])), "");
    }

    #[test]
    fn edge_validate_answers_refuses_empty_blank_and_numbers() {
        assert_eq!(check(&ans("variant=")), VARIANTS);
        assert_eq!(check(&ans("dataDir=   ")), "dataDir:[]");
        assert_eq!(check(&ans("confirm=#0")), "confirm:[]");
        assert_eq!(check(&ans("confirm=#-1")), "confirm:[]");
        assert_eq!(check(&list(&["variant"])), "answers:[]");
    }

    #[test]
    fn edge_validate_answers_menu_is_exact_text() {
        let c = choices(&["", " ", "中文", "on", "on"], &[]);
        for v in ["", " ", "中文", "on"] {
            assert_eq!(check_with(&with(ans(""), "variant", s(v)), &c), "");
        }
        assert_eq!(
            check_with(&ans("variant=  "), &c),
            "variant:[| |中文|on|on]"
        );
    }

    #[test]
    fn edge_path_length_up_to_bound_accepted() {
        for len in [4095, 4096] {
            let path = path_of_len(len);
            assert_eq!(check(&with(ans(""), "dataDir", s(&path))), "");
            let answers = with(
                with(ans(COMPLETE), "dataDir", s(&path)),
                "confirmedDataDir",
                s(&path),
            );
            let r = eval(&input(answers, &[], &[]));
            assert_eq!(summary(&r), "PreparationRequired - w1");
            let mut i = input(ans(""), &[], &[]);
            i.defaults.data_dir = Some(path);
            assert_eq!(summary(&eval(&i)), "Questions - w1");
        }
    }

    #[test]
    fn edge_path_length_over_bound_refused() {
        let long = path_of_len(4097);
        assert_eq!(check(&with(ans(""), "dataDir", s(&long))), "dataDir:[]");
        let r = eval(&input(with(ans(COMPLETE), "dataDir", s(&long)), &[], &[]));
        assert_eq!(summary(&r), "Invalid dataDir:[] w0");
        let mut i = input(ans(""), &[], &[]);
        i.defaults.data_dir = Some(long);
        assert_eq!(summary(&eval(&i)), "Invalid dataDir:[] w0");
    }

    #[test]
    fn edge_evaluate_refuses_empty_blank_numbers_and_shape() {
        let bad = |extra: &str| {
            let answers = ans(&format!("{COMPLETE};{extra}"));
            summary(&eval(&input(answers, &[], &[])))
        };
        assert_eq!(bad("variant="), format!("Invalid {VARIANTS} w0"));
        assert_eq!(bad("dataDir=  "), "Invalid dataDir:[] w0");
        assert_eq!(bad("confirm=#0"), "Invalid confirm:[] w0");
        assert_eq!(bad("confirm=#-1"), "Invalid confirm:[] w0");
        let r = eval(&input(list(&["useDefaults"]), &[], &[]));
        assert_eq!(summary(&r), "Invalid answers:[] w0");
    }

    #[test]
    fn edge_evaluate_accepts_cjk_and_login_ids() {
        let r = eval(&input(
            ans(&format!(
                "{COMPLETE};dataDir=@資料 夾;confirmedDataDir=@資料 夾"
            )),
            &[],
            &[],
        ));
        assert_eq!(summary(&r), "PreparationRequired - w1");
        assert_eq!(r.resolved_data_dir, Some(at("資料 夾")));
        let ids = ["", " ", "執行", "執行"];
        let r = eval(&input(
            with(ans(COMPLETE), "loginRuntimes", list(&ids)),
            &[],
            &ids,
        ));
        assert_eq!(summary(&r), "PreparationRequired - w1");
        assert_eq!(r.answers.login_runtimes, strs(&ids));
        let copilot = ["github.copilot"];
        let unknown = with(ans(COMPLETE), "loginRuntimes", list(&["x.unknown"]));
        let r = eval(&input(unknown, &copilot, &copilot));
        assert_eq!(summary(&r), "Invalid loginRuntimes:[github.copilot] w0");
    }

    #[test]
    fn edge_evaluate_refuses_bad_defaults() {
        type Change = fn(&mut SetupAnswers);
        let cases: [(&str, Change); 5] = [
            ("dataDir:[]", |d| d.data_dir = Some(String::new())),
            ("dataDir:[]", |d| d.data_dir = Some("  ".to_string())),
            ("dataDir:[]", |d| d.data_dir = None),
            (VARIANTS, |d| d.variant = None),
            ("dataDir:[]", |d| {
                d.data_dir = Some("/sk-secret-value".to_string())
            }),
        ];
        for (want, change) in cases {
            let mut i = input(ans(""), &[], &[]);
            change(&mut i.defaults);
            let r = eval(&i);
            assert_eq!(summary(&r), format!("Invalid {want} w0"));
            let shown = r.questions.iter().filter_map(|q| q.default.as_deref());
            let mut shown = shown.chain(r.answers.data_dir.as_deref());
            assert!(!shown.any(|t| t.contains("sk-secret-value")));
        }

        let mut bad = input(ans(""), &["a", "b"], &["a", "b"]);
        bad.defaults.runtime = Some("no.such".to_string());
        let refused = eval(&bad);
        assert_eq!(summary(&refused), "Invalid runtime:[a|b] w0");
        let cleared = eval(&input(ans(""), &[], &[]));
        assert_eq!(summary(&cleared), "Questions - w1");
    }

    #[test]
    fn edge_evaluate_accepts_cjk_defaults_and_keeps_lists() {
        let mut i = input(ans(""), &[], &[]);
        i.defaults.data_dir = Some(at("資料"));
        i.defaults.login_runtimes = strs(&["a", "a"]);
        let r = eval(&i);
        assert_eq!(summary(&r), "Questions - w1");
        assert_eq!(r.resolved_data_dir, Some(at("資料")));
        assert_eq!(r.answers.login_runtimes, strs(&["a", "a"]));
    }

    #[test]
    fn edge_evaluate_signed_in_ids_as_given() {
        for signed in [&["", " "][..], &["執行"], &["a", "a"], &["a", "b", "c"]] {
            let r = eval(&input(ans(""), signed, signed));
            let runtimes: Vec<String> = r
                .install_details
                .iter()
                .map(|d| d.runtime.clone())
                .collect();
            assert_eq!(runtimes, strs(signed));
            assert!(
                r.questions.iter().all(|q| q.id != "review"),
                "review is never asked"
            );
            if signed == ["執行"] {
                assert_eq!(r.install_details[0].name, "");
            }
        }
    }

    #[test]
    fn edge_evaluate_texts_without_catalog_entries() {
        for lang in [SetupLanguage::En, SetupLanguage::ZhTw] {
            let clis = match lang {
                SetupLanguage::En => (
                    "Which CLIs do you use?",
                    "Only the CLIs you choose here are downloaded and set up. pi stands in the list as 'pi: your own API key, paid by use'; choosing it IS your Yes to paid-by-use API keys, not choosing it is the No.",
                ),
                SetupLanguage::ZhTw => (
                    "你要用哪些 CLI？",
                    "只有在這裡選的 CLI 才會下載及設定。pi 在清單中是「pi：你自己的 API 金鑰，按用量計費」；選它就是你對按用量計費 API 的「是」，不選就是「否」。",
                ),
            };
            let meaning = match lang {
                SetupLanguage::En => (
                    "Download the model for searching by meaning, also in another language, and for pictures and sound (about 360 MB, up to about 900 MB with pictures and sound)? [y/N]",
                    concat!(
                        "Yes also finds notes by what they mean, across Chinese and English, ",
                        "not only by word. After your yes the first use downloads about 360 MB ",
                        "(ONNX Runtime from github.com, the text model from huggingface.co), ",
                        "up to about 900 MB with pictures and sound, checks it, and runs it on ",
                        "this machine; it needs about 0.5 GB of memory, 1.5 GB while pictures ",
                        "or sounds are indexed. Nothing is fetched before your yes, not in the ",
                        "background either. No answer or No keeps word search and everything works. ",
                        "Change later: wefton settings set search.meaning on|off --actor human:<name>."
                    ),
                ),
                SetupLanguage::ZhTw => (
                    "要下載語意搜尋模型嗎（也可用另一種語言查，還能查圖片和聲音；約 360 MB，有圖片和聲音最多約 900 MB）？[y/N]",
                    "選「是」後，除了比對字詞，也能依意思找到筆記，中英文互通。你說好之後，第一次使用時會下載約 360 MB（ONNX Runtime 來自 github.com，文字模型來自 huggingface.co），有圖片和聲音最多約 900 MB，驗證後在本機執行；需要約 0.5 GB 記憶體，建立圖片或聲音索引時約 1.5 GB。你說好之前什麼都不會下載，背景也不會。不回答或選「否」則只用字詞搜尋，一切照常用。之後可用 wefton settings set search.meaning on|off --actor human:<name> 變更。",
                ),
            };
            let r = run(
                &input(ans(""), &["github.copilot"], &[]),
                Screen::Welcome,
                lang.clone(),
            );
            assert_eq!(r.questions.len(), 2);
            assert_eq!(r.questions[0].id, "runtime");
            assert_eq!(r.questions[1].id, "searchByMeaning");
            let texts = r
                .questions
                .iter()
                .map(|q| (q.label.as_str(), q.explanation.as_str()));
            assert_eq!(texts.collect::<Vec<_>>(), vec![clis, meaning]);
            // Neither question carries a notice on this machine.
            assert!(r.questions.iter().all(|q| q.notice.is_none()));
            let intro = match lang {
                SetupLanguage::En => {
                    "Welcome to Wefton setup. This first screen collects the choices that follow."
                }
                SetupLanguage::ZhTw => "歡迎使用 Wefton 設定。這個第一畫面會收集接下來的選項。",
            };
            assert_eq!(r.explanation, intro);
            assert_eq!(r.install_details[0].name, "");
            assert!(matches!(r.screen, Some(Screen::Agents)));
        }
    }
}

#[path = "../../src/i18n.rs"]
pub(crate) mod i18n;

use wefton_setup_rules::i18n::{SetupCatalog, SetupLanguage, setup_text};

fn embedded_catalog() -> SetupCatalog {
    let catalog = i18n::embedded_catalog().expect("embedded catalogue");
    SetupCatalog {
        en: catalog.en,
        zh_tw: catalog.zh_tw,
    }
}

const KEY: &str = "retention_policy_line";
const EN: &str = "Temporary files and unused resources are cleaned up automatically.";
const ZH: &str = "暫存檔與未使用的資源會自動清理。";

#[test]
fn retention_english_line() {
    let catalog = embedded_catalog();
    let line = setup_text(&catalog, SetupLanguage::En, KEY).expect("English line");
    assert_eq!(line, EN);
    assert!(!line.contains('\n'));
    assert!(line.ends_with('.'));
}

#[test]
fn retention_chinese_line() {
    let catalog = embedded_catalog();
    let line = setup_text(&catalog, SetupLanguage::ZhTw, KEY).expect("Chinese line");
    assert_eq!(line, ZH);
    assert!(!line.contains('\n'));
    assert!(line.ends_with('。'));
}

#[test]
fn unknown_key_returns_none() {
    let catalog = embedded_catalog();
    assert_eq!(setup_text(&catalog, SetupLanguage::En, "unknown_key"), None);
    assert_eq!(
        setup_text(&catalog, SetupLanguage::ZhTw, "unknown_key"),
        None
    );
}

#[test]
fn embedded_catalog_contains_both_translations() {
    let catalog = embedded_catalog();
    assert_eq!(catalog.en.get(KEY).map(String::as_str), Some(EN));
    assert_eq!(catalog.zh_tw.get(KEY).map(String::as_str), Some(ZH));
    assert_eq!(
        setup_text(&catalog, SetupLanguage::En, KEY).as_deref(),
        Some(EN)
    );
    let source_catalog = i18n::embedded_catalog().expect("embedded catalogue");
    assert!(i18n::has_key_parity(&source_catalog));
    i18n::catalog_parity(&source_catalog);
    let mut unpaired_catalog = source_catalog.clone();
    unpaired_catalog.zh_tw.remove(KEY);
    assert!(!i18n::has_key_parity(&unpaired_catalog));
    assert_eq!(
        i18n::setup_text(&source_catalog, i18n::SetupLanguage::En, KEY).as_deref(),
        Some(EN)
    );
    assert_eq!(
        i18n::safety_text(&source_catalog, i18n::SetupLanguage::En, KEY).as_deref(),
        Some(EN)
    );
    assert_eq!(
        i18n::language_for_locale("zh-TW"),
        i18n::SetupLanguage::ZhTw
    );
    assert_eq!(
        i18n::copy_lang(&i18n::SetupLanguage::En),
        i18n::SetupLanguage::En
    );
}

#[test]
fn one_vendor_review_notice_names_the_question_in_both_languages() {
    let en = i18n::one_vendor_review_notice(i18n::SetupLanguage::En).expect("English notice");
    for needle in [
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
    ] {
        assert!(en.contains(needle), "{en}");
    }
    let zh = i18n::one_vendor_review_notice(i18n::SetupLanguage::ZhTw).expect("Chinese notice");
    assert!(zh.contains("可否由同廠商審查自己的工作"), "{zh}");
}

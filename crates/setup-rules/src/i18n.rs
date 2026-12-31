#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupLanguage {
    En,
    ZhTw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupCatalog {
    pub en: std::collections::BTreeMap<String, String>,
    pub zh_tw: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogParity;

pub fn catalog_parity(catalog: &crate::i18n::SetupCatalog) -> crate::i18n::CatalogParity {
    let _same_keys = has_key_parity(catalog);
    CatalogParity
}

pub fn has_key_parity(catalog: &crate::i18n::SetupCatalog) -> bool {
    catalog.en.keys().all(|key| catalog.zh_tw.contains_key(key))
        && catalog.zh_tw.keys().all(|key| catalog.en.contains_key(key))
}

pub fn setup_text(
    catalog: &crate::i18n::SetupCatalog,
    lang: crate::i18n::SetupLanguage,
    key: &str,
) -> Option<String> {
    lookup(catalog, lang, key)
}

pub fn safety_text(
    catalog: &crate::i18n::SetupCatalog,
    lang: crate::i18n::SetupLanguage,
    key: &str,
) -> Option<String> {
    lookup(catalog, lang, key)
}

/// The one-vendor review notice in the setup language: the vendor
/// question and the command that answers it. Shown when exactly one
/// vendor is signed in.
pub fn one_vendor_review_notice(lang: crate::i18n::SetupLanguage) -> Option<String> {
    let catalog = embedded_catalog().ok()?;
    setup_text(&catalog, lang, "review.answer.one")
}

pub fn language_for_locale(locale: &str) -> crate::i18n::SetupLanguage {
    let locale = if locale.is_empty() { "en" } else { locale };
    let requested = locale.split('.').next().unwrap_or("").replace('_', "-");
    let regional = regional_tag(&requested).unwrap_or_else(|| requested.clone());
    let bare = requested.split('-').next().unwrap_or("");
    let ids = [("en", SetupLanguage::En), ("zh-TW", SetupLanguage::ZhTw)];
    for wanted in [requested.as_str(), regional.as_str()] {
        if let Some((_, lang)) = ids.iter().find(|(id, _)| id.eq_ignore_ascii_case(wanted)) {
            return copy_lang(lang);
        }
    }
    ids.iter()
        .find(|(id, _)| *id == bare)
        .map_or(SetupLanguage::En, |(_, lang)| copy_lang(lang))
}

pub(crate) fn copy_lang(lang: &SetupLanguage) -> SetupLanguage {
    match lang {
        SetupLanguage::En => SetupLanguage::En,
        SetupLanguage::ZhTw => SetupLanguage::ZhTw,
    }
}

fn lookup(catalog: &SetupCatalog, lang: SetupLanguage, key: &str) -> Option<String> {
    match lang {
        SetupLanguage::En => catalog.en.get(key).cloned(),
        SetupLanguage::ZhTw => catalog
            .zh_tw
            .get(key)
            .or_else(|| catalog.en.get(key))
            .cloned(),
    }
}

fn regional_tag(tag: &str) -> Option<String> {
    let letters = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic());
    let alnum = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    let mut parts = tag.split('-').peekable();
    let language = parts.next()?;
    if !letters(language) || !matches!(language.len(), 2 | 3 | 5..=8) {
        return None;
    }
    if parts.peek().is_some_and(|s| s.len() == 4 && letters(s)) {
        parts.next();
    }
    let mut region = None;
    if let Some(r) = parts.peek() {
        let digits = r.len() == 3 && r.chars().all(|c| c.is_ascii_digit());
        if (r.len() == 2 && letters(r)) || digits {
            region = Some(r.to_ascii_uppercase());
            parts.next();
        }
    }
    if !parts.all(alnum) {
        return None;
    }
    let language = language.to_ascii_lowercase();
    Some(match region {
        Some(r) => format!("{language}-{r}"),
        None => language,
    })
}

const SCREENS_ASSET: &str = include_str!("../../../assets/setup/screens.json");

pub(crate) fn embedded_catalog() -> Result<SetupCatalog, String> {
    let mut catalog = catalog_from_json(SCREENS_ASSET)?;
    catalog.en.insert(
        "retention_policy_line".to_string(),
        "Temporary files and unused resources are cleaned up automatically.".to_string(),
    );
    catalog.zh_tw.insert(
        "retention_policy_line".to_string(),
        "暫存檔與未使用的資源會自動清理。".to_string(),
    );
    catalog.en.insert(
        "label.allowApiKeyModels".to_string(),
        "Use API keys (paid by use)? [y/N]".to_string(),
    );
    catalog.en.insert(
        "allowApiKeyModels".to_string(),
        "Yes lets setup download and run Pi, including with free providers or local endpoints."
            .to_string(),
    );
    catalog.zh_tw.insert(
        "label.allowApiKeyModels".to_string(),
        "使用按用量計費的 API 金鑰嗎？[y/N]".to_string(),
    );
    catalog.zh_tw.insert(
        "allowApiKeyModels".to_string(),
        "選「是」才可下載及執行 Pi，即使使用免費供應商或本機服務亦然。".to_string(),
    );
    catalog.en.insert(
        "label.searchByMeaning".to_string(),
        "Download the model for searching by meaning, also in another language, and for pictures and sound (about 360 MB, up to about 900 MB with pictures and sound)? [y/N]".to_string(),
    );
    catalog.en.insert(
        "searchByMeaning".to_string(),
        concat!(
            "Yes also finds notes by what they mean, across Chinese and English, not only by word. ",
            "After your yes the first use downloads about 360 MB (ONNX Runtime from github.com, the text model ",
            "from huggingface.co), up to about 900 MB with pictures and sound, checks it, and runs it on this machine; ",
            "it needs about 0.5 GB of memory, 1.5 GB while pictures or sounds are indexed. ",
            "Nothing is fetched before your yes, not in the background either. ",
            "No answer or No keeps word search and everything works. ",
            "Change later: wefton settings set search.meaning on|off --actor human:<name>."
        )
        .to_string(),
    );
    catalog.zh_tw.insert(
        "label.searchByMeaning".to_string(),
        "要下載語意搜尋模型嗎（也可用另一種語言查，還能查圖片和聲音；約 360 MB，有圖片和聲音最多約 900 MB）？[y/N]".to_string(),
    );
    catalog.zh_tw.insert(
        "searchByMeaning".to_string(),
        "選「是」後，除了比對字詞，也能依意思找到筆記，中英文互通。你說好之後，第一次使用時會下載約 360 MB（ONNX Runtime 來自 github.com，文字模型來自 huggingface.co），有圖片和聲音最多約 900 MB，驗證後在本機執行；需要約 0.5 GB 記憶體，建立圖片或聲音索引時約 1.5 GB。你說好之前什麼都不會下載，背景也不會。不回答或選「否」則只用字詞搜尋，一切照常用。之後可用 wefton settings set search.meaning on|off --actor human:<name> 變更。".to_string(),
    );
    catalog.en.insert(
        "meaning.cannot.system".to_string(),
        "This machine cannot run the meaning-search model: it is published for Linux on 64-bit Intel/AMD processors only, so search stays word-only.".to_string(),
    );
    catalog.en.insert(
        "meaning.cannot.memory".to_string(),
        "This machine cannot run the meaning-search model: it needs at least 1 GB of memory, so search stays word-only.".to_string(),
    );
    catalog.en.insert(
        "meaning.cannot.disk".to_string(),
        "This machine cannot run the meaning-search model: the download needs at least 1 GB of free disk, so search stays word-only.".to_string(),
    );
    catalog.en.insert(
        "meaning.weak".to_string(),
        "This computer may become slow while the meaning-search model runs; No is recommended."
            .to_string(),
    );
    catalog.zh_tw.insert(
        "meaning.cannot.system".to_string(),
        "這台電腦跑不動語意搜尋模型：它只有 Linux 64 位元 Intel/AMD 版，搜尋維持只用字詞。"
            .to_string(),
    );
    catalog.zh_tw.insert(
        "meaning.cannot.memory".to_string(),
        "這台電腦跑不動語意搜尋模型：至少需要 1 GB 記憶體，搜尋維持只用字詞。".to_string(),
    );
    catalog.zh_tw.insert(
        "meaning.cannot.disk".to_string(),
        "這台電腦跑不動語意搜尋模型：下載至少需要 1 GB 可用磁碟空間，搜尋維持只用字詞。"
            .to_string(),
    );
    catalog.zh_tw.insert(
        "meaning.weak".to_string(),
        "跑語意搜尋模型時這台電腦可能會變慢；建議選「否」。".to_string(),
    );
    catalog.en.insert(
        "no_runtime_probed".to_string(),
        "Probe a runtime or sign in before confirming setup.".to_string(),
    );
    catalog.zh_tw.insert(
        "no_runtime_probed".to_string(),
        "確認設定前，請先探測執行環境或登入。".to_string(),
    );
    catalog.en.insert(
        "label.review".to_string(),
        "Which tasks should be reviewed? standard / t3-only / off".to_string(),
    );
    catalog.zh_tw.insert(
        "label.review".to_string(),
        "哪些任務要審查？standard／t3-only／off".to_string(),
    );
    catalog.en.insert(
        "review".to_string(),
        "standard: T0 never, T1 every 5th report and after each repair, T2 and T3 always; most quota, least risk. t3-only: only T3; little quota, mistakes in T1 and T2 reach you unread. off: nothing; no review quota, every mistake can reach you.".to_string(),
    );
    catalog.zh_tw.insert(
        "review".to_string(),
        "standard：T0 不審查，T1 每 5 次回報抽 1 次與每次返工後，T2、T3 一律審查；用量最多、風險最低。t3-only：只審查 T3；用量少，T1、T2 的錯誤不經審查就到你手上。off：都不審查；不花審查用量，任何錯誤都可能到你手上。".to_string(),
    );
    catalog.en.insert(
        "review.reason.multiple".to_string(),
        "Two or more tools are signed in: standard is advised.".to_string(),
    );
    catalog.zh_tw.insert(
        "review.reason.multiple".to_string(),
        "已登入兩個以上的工具：建議 standard。".to_string(),
    );
    catalog.en.insert(
        "review.reason.one".to_string(),
        "One tool is signed in: t3-only is advised, because a reviewer of the same vendor shares its blind spots and uses the same quota. Also answer, for each project: may a vendor review its own work when no other vendor is available? To allow it run `wefton settings set review.diversity prefer --project <id> --actor human:<name>` (another vendor first, the same one when there is no other; to refuse it, answer `require` instead of `prefer`); unanswered, every review waits for this answer.".to_string(),
    );
    catalog.zh_tw.insert(
        "review.reason.one".to_string(),
        "只登入一個工具：建議 t3-only，因為同廠商的審查者有相同盲點，用的也是同一份配額。另請為每個專案回答：沒有其他廠商可用時，可否由同廠商審查自己的工作？若允許，執行 `wefton settings set review.diversity prefer --project <id> --actor human:<name>`（先找其他廠商，沒有時才用同廠商；若拒絕，以 `require` 代替 `prefer`）；未回答前，每次審查都會等待此回答。"
            .to_string(),
    );
    catalog.en.insert(
        "review.answer.one".to_string(),
        "One vendor is signed in: also answer, for each project: may a vendor review its own work when no other vendor is available? To allow it run `wefton settings set review.diversity prefer --project <id> --actor human:<name>` (another vendor first, the same one when there is no other; to refuse it, answer `require` instead of `prefer`); unanswered, every review waits for this answer. Allowing means the review is done by another agent of the same vendor and is not independent of that vendor.".to_string(),
    );
    catalog.zh_tw.insert(
        "review.answer.one".to_string(),
        "只登入一家廠商：另請為每個專案回答：沒有其他廠商可用時，可否由同廠商審查自己的工作？若允許，執行 `wefton settings set review.diversity prefer --project <id> --actor human:<name>`（先找其他廠商，沒有時才用同廠商；若拒絕，以 `require` 代替 `prefer`）；未回答前，每次審查都會等待此回答。允許代表審查由同廠商的另一個代理執行，且對該廠商不具獨立性。"
            .to_string(),
    );
    catalog.en.insert(
        "review.reason.none".to_string(),
        "No tool is signed in yet.".to_string(),
    );
    catalog.zh_tw.insert(
        "review.reason.none".to_string(),
        "尚未登入任何工具。".to_string(),
    );
    catalog.en.insert(
        "review.reason.saved".to_string(),
        "You chose this before.".to_string(),
    );
    catalog.zh_tw.insert(
        "review.reason.saved".to_string(),
        "這是你先前的選擇。".to_string(),
    );
    Ok(catalog)
}

fn catalog_from_json(text: &str) -> Result<SetupCatalog, String> {
    let mut reader = Reader {
        chars: text.chars().collect(),
        at: 0,
    };
    let mut en = None;
    let mut zh_tw = None;
    reader.object(|reader, key| {
        match key.as_str() {
            "en" => en = Some(reader.string_map()?),
            "zh-TW" => zh_tw = Some(reader.string_map()?),
            _ => reader.skip_value()?,
        }
        Ok(())
    })?;
    if reader.peek().is_some() {
        return Err("text after the document".to_string());
    }
    match (en, zh_tw) {
        (Some(en), Some(zh_tw)) => Ok(SetupCatalog { en, zh_tw }),
        _ => Err("the en or zh-TW catalogue is missing".to_string()),
    }
}

type Map = std::collections::BTreeMap<String, String>;

struct Reader {
    chars: Vec<char>,
    at: usize,
}

impl Reader {
    fn peek(&mut self) -> Option<char> {
        while self
            .chars
            .get(self.at)
            .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        {
            self.at += 1;
        }
        self.chars.get(self.at).copied()
    }

    fn expect(&mut self, wanted: char) -> Result<(), String> {
        if self.peek() == Some(wanted) {
            self.at += 1;
            Ok(())
        } else {
            Err(format!("expected '{wanted}' at character {}", self.at))
        }
    }

    fn object(
        &mut self,
        mut member: impl FnMut(&mut Self, String) -> Result<(), String>,
    ) -> Result<(), String> {
        self.expect('{')?;
        if self.peek() == Some('}') {
            self.at += 1;
            return Ok(());
        }
        loop {
            let key = self.string()?;
            self.expect(':')?;
            member(self, key)?;
            match self.peek() {
                Some(',') => self.at += 1,
                Some('}') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(format!("expected ',' or '}}' at character {}", self.at)),
            }
        }
    }

    fn string_map(&mut self) -> Result<Map, String> {
        let mut map = Map::new();
        self.object(|reader, key| {
            let value = reader.string()?;
            map.insert(key, value);
            Ok(())
        })?;
        Ok(map)
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            match self.next_char()? {
                '"' => return Ok(out),
                '\\' => {
                    let escaped = self.next_char()?;
                    out.push(match escaped {
                        '"' | '\\' | '/' => escaped,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => self.unicode_escape()?,
                        _ => return Err(format!("bad escape at character {}", self.at)),
                    });
                }
                c if (c as u32) < 0x20 => {
                    return Err(format!("control character in a string at {}", self.at));
                }
                c => out.push(c),
            }
        }
    }

    fn next_char(&mut self) -> Result<char, String> {
        let c = self
            .chars
            .get(self.at)
            .copied()
            .ok_or_else(|| "unterminated string".to_string())?;
        self.at += 1;
        Ok(c)
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut value = 0;
        for _ in 0..4 {
            let digit = self
                .next_char()?
                .to_digit(16)
                .ok_or_else(|| "bad unicode escape".to_string())?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let high = self.hex4()?;
        let code = if (0xD800..0xDC00).contains(&high) {
            if self.next_char()? != '\\' || self.next_char()? != 'u' {
                return Err("unpaired surrogate".to_string());
            }
            let low = self.hex4()?;
            if !(0xDC00..0xE000).contains(&low) {
                return Err("unpaired surrogate".to_string());
            }
            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| "unpaired surrogate".to_string())
    }

    fn skip_value(&mut self) -> Result<(), String> {
        match self.peek() {
            Some('{') => self.object(|reader, _| reader.skip_value()),
            Some('[') => {
                self.at += 1;
                if self.peek() == Some(']') {
                    self.at += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    match self.peek() {
                        Some(',') => self.at += 1,
                        Some(']') => {
                            self.at += 1;
                            return Ok(());
                        }
                        _ => return Err(format!("expected ',' or ']' at character {}", self.at)),
                    }
                }
            }
            Some('"') => self.string().map(|_| ()),
            Some(c) if c == '-' || c.is_ascii_alphanumeric() => {
                let start = self.at;
                while self
                    .chars
                    .get(self.at)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '.'))
                {
                    self.at += 1;
                }
                let word: String = self.chars[start..self.at].iter().collect();
                let number = !word.starts_with('+') && word.parse::<f64>().is_ok();
                if number || matches!(word.as_str(), "true" | "false" | "null") {
                    Ok(())
                } else {
                    Err(format!("bad value at character {start}"))
                }
            }
            _ => Err(format!("expected a value at character {}", self.at)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_handles_escapes_and_surrogate_pairs() {
        let text = r#"{"screens":[{"id":"welcome","n":[1,-2.5e3,true,null,{}]}],
            "en":{"k":"a\"b\\\/\nA😀"},"zh-TW":{"k":"中"}}"#;
        let catalog = match catalog_from_json(text) {
            Ok(c) => c,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(
            catalog.en.get("k").map(String::as_str),
            Some("a\"b\\/\nA\u{1F600}")
        );
        assert_eq!(catalog.zh_tw.get("k").map(String::as_str), Some("中"));
    }

    #[test]
    fn reader_refuses_broken_documents() {
        for text in [
            r#"{"en":{}}"#,
            r#"{"en":{"k":1},"zh-TW":{}}"#,
            r#"{"en":{},"zh-TW":{}} x"#,
            r#"{"en":{"k":"\ud800"},"zh-TW":{}}"#,
            r#"{"en":{},"zh-TW":{},"screens":[wrong]}"#,
            r#"{"en":{"k":"open"#,
        ] {
            assert!(catalog_from_json(text).is_err(), "{text}");
        }
    }

    #[test]
    fn embedded_asset_is_readable() {
        assert!(embedded_catalog().is_ok());
    }

    #[test]
    fn regional_tag_follows_intl_locale() {
        assert_eq!(regional_tag("zh-Hant-TW").as_deref(), Some("zh-TW"));
        assert_eq!(regional_tag("en-us").as_deref(), Some("en-US"));
        assert_eq!(regional_tag("C"), None);
        assert_eq!(regional_tag("es-419").as_deref(), Some("es-419"));
    }
}

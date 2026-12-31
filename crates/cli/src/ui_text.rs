use crate::cli_output::Language;

pub fn lang_from(env: &dyn Fn(&str) -> Option<String>) -> Language {
    if let Some(value) = env("WEFTON_LANG") {
        // The POSIX spelling counts too: `zh_TW` gave English here
        // while the locale fallback below honors it.
        match value.trim() {
            "en" => return Language::En,
            "zh-TW" | "zh_TW" | "zh_Hant" => return Language::ZhTw,
            _ => {}
        }
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| env(name))
        .find(|value| !value.trim().is_empty());
    match locale {
        Some(value)
            if ["zh_TW", "zh-TW", "zh_Hant"]
                .iter()
                .any(|prefix| value.trim().starts_with(prefix)) =>
        {
            Language::ZhTw
        }
        _ => Language::En,
    }
}

pub fn lang() -> Language {
    lang_from(&|name| std::env::var(name).ok())
}

pub fn pick_lang<'a>(lang: Language, en: &'a str, zh: &'a str) -> &'a str {
    match lang {
        Language::En => en,
        Language::ZhTw => zh,
    }
}

pub fn pick<'a>(en: &'a str, zh: &'a str) -> &'a str {
    pick_lang(lang(), en, zh)
}

pub fn unavailable_checks(markers: &str, tools: &str) -> String {
    match lang() {
        Language::En => format!(
            "Found {markers}. The host does not provide {tools}, so no check was added for them."
        ),
        Language::ZhTw => format!("找到 {markers}。主機未提供 {tools}，因此未新增對應的檢查。"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| {
            owned
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn ctx_lang() {
        assert_eq!(
            lang_from(&env_of(&[("WEFTON_LANG", "zh-TW")])),
            Language::ZhTw
        );
        // The POSIX spelling counts in `WEFTON_LANG` as in `LANG`.
        assert_eq!(
            lang_from(&env_of(&[("WEFTON_LANG", "zh_TW")])),
            Language::ZhTw
        );
        assert_eq!(
            lang_from(&env_of(&[("WEFTON_LANG", "zh_Hant")])),
            Language::ZhTw
        );
        assert_eq!(
            lang_from(&env_of(&[("WEFTON_LANG", "en"), ("LANG", "zh_TW.UTF-8")])),
            Language::En
        );
        assert_eq!(
            lang_from(&env_of(&[("LANG", "zh_TW.UTF-8")])),
            Language::ZhTw
        );
        assert_eq!(
            lang_from(&env_of(&[("LC_ALL", "zh_Hant_TW")])),
            Language::ZhTw
        );
        assert_eq!(
            lang_from(&env_of(&[("LC_ALL", "en_US.UTF-8"), ("LANG", "zh_TW")])),
            Language::En
        );
        assert_eq!(lang_from(&env_of(&[("LANG", "en_US")])), Language::En);
        assert_eq!(lang_from(&env_of(&[])), Language::En);
        assert_eq!(pick_lang(Language::En, "missing", "缺少"), "missing");
        assert_eq!(pick_lang(Language::ZhTw, "missing", "缺少"), "缺少");
    }
}

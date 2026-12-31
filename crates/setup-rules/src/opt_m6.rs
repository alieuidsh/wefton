pub(crate) fn eligible_runtimes(signed_in: &[String], offered: &[String]) -> Vec<String> {
    let mut eligible = prefill_candidates(signed_in, offered);
    // Pi has no vendor sign-in: its route is set up after setup, so an
    // offered Pi is always choosable and choosing it IS the person's
    // Yes to paid-by-use API keys.
    if offered.contains(&crate::engine::PI_RUNTIME.to_string())
        && !eligible.contains(&crate::engine::PI_RUNTIME.to_string())
    {
        eligible.push(crate::engine::PI_RUNTIME.to_string());
    }
    eligible
}

/// The runtimes a default may be drawn from: signed in AND offered.
/// Pi joins this list only through a sign-in (a route exists, so
/// consent was given before) or an explicit choice, never by prefill.
fn prefill_candidates(signed_in: &[String], offered: &[String]) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for id in signed_in {
        if offered.contains(id) && !candidates.contains(id) {
            candidates.push(id.clone());
        }
    }
    candidates
}

pub(crate) fn prefilled_runtime(
    current: Option<&str>,
    signed_in: &[String],
    offered: &[String],
) -> Option<String> {
    let candidates = prefill_candidates(signed_in, offered);
    match candidates.len() {
        1 => candidates.into_iter().next(),
        0 => None,
        _ => match current {
            Some(value) if !candidates.iter().any(|id| id == value) => Some(value.to_string()),
            _ => None,
        },
    }
}

pub(crate) fn add_m6_texts(catalog: &mut crate::i18n::SetupCatalog) {
    catalog.en.insert(
        "intro".to_string(),
        "Welcome to Wefton setup. This first screen collects the choices that follow.".to_string(),
    );
    catalog.zh_tw.insert(
        "intro".to_string(),
        "歡迎使用 Wefton 設定。這個第一畫面會收集接下來的選項。".to_string(),
    );
    catalog
        .en
        .insert("label.sandbox".to_string(), "Sandbox file".to_string());
    catalog
        .zh_tw
        .insert("label.sandbox".to_string(), "沙箱檔案".to_string());
    catalog.en.insert(
        "sandbox".to_string(),
        "File that holds the sandbox settings for the selected runtime.".to_string(),
    );
    catalog.zh_tw.insert(
        "sandbox".to_string(),
        "保存所選執行環境沙箱設定的檔案。".to_string(),
    );
    catalog.en.insert(
        "label.runtime".to_string(),
        "Which CLIs do you use?".to_string(),
    );
    catalog
        .zh_tw
        .insert("label.runtime".to_string(), "你要用哪些 CLI？".to_string());
    catalog.en.insert(
        "runtime".to_string(),
        "Only the CLIs you choose here are downloaded and set up. pi stands in the list as 'pi: your own API key, paid by use'; choosing it IS your Yes to paid-by-use API keys, not choosing it is the No.".to_string(),
    );
    catalog.zh_tw.insert(
        "runtime".to_string(),
        "只有在這裡選的 CLI 才會下載及設定。pi 在清單中是「pi：你自己的 API 金鑰，按用量計費」；選它就是你對按用量計費 API 的「是」，不選就是「否」。"
            .to_string(),
    );
}

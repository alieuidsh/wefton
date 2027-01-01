//! Core rules: the non-replaceable suffix the core adds after every mod's text.
//!
//! Each role text is split into style (the mod carries it) and core rules
//! (they stay here, under `core/`). The complete text an agent receives is
//! always `style + core`, so a mod's text can never remove or reorder the
//! core rules: for the built-in mod that sum is byte for byte the text the
//! program sent before mods existed.

use std::sync::OnceLock;

use crate::model::ModTexts;

/// The core suffix of one L1 role text.
pub fn l1_core(role: &str) -> Option<&'static str> {
    match role {
        "worker" => Some(include_str!("../core/roles/worker.md")),
        "reviewer" => Some(include_str!("../core/roles/reviewer.md")),
        "researcher" => Some(include_str!("../core/roles/researcher.md")),
        "dispatcher" => Some(include_str!("../core/roles/dispatcher.md")),
        _ => None,
    }
}

/// The core suffix of one L2 detail page.
pub fn details_core(page: &str) -> Option<&'static str> {
    match page {
        "shared" => Some(include_str!("../core/details/shared.md")),
        "worker" => Some(include_str!("../core/details/worker.md")),
        "reviewer" => Some(include_str!("../core/details/reviewer.md")),
        "researcher" => Some(include_str!("../core/details/researcher.md")),
        "dispatcher" => Some(include_str!("../core/details/dispatcher.md")),
        _ => None,
    }
}

/// The complete L1 text for `role`: the mod's style plus the core suffix.
pub fn complete_l1(texts: &ModTexts, role: &str) -> Option<String> {
    let style = texts.roles.get(role)?;
    let separator = if style.ends_with('\n') { "" } else { "\n" };
    Some(format!("{style}{separator}{}", l1_core(role)?))
}

/// The full role details every role shares, as they stand before its own.
pub fn shared_l2(texts: &ModTexts) -> Option<String> {
    detail_with_core(texts, "shared")
}

fn detail_with_core(texts: &ModTexts, page: &str) -> Option<String> {
    let style = texts.details.get(page)?;
    let separator = if style.ends_with('\n') { "" } else { "\n" };
    Some(format!("{style}{separator}{}", details_core(page)?))
}

/// The complete L2 details for `role`: the shared page plus the role page,
/// each the mod's style plus the core suffix, joined as before.
pub fn complete_l2(texts: &ModTexts, role: &str) -> Option<String> {
    let shared = shared_l2(texts)?;
    let body = detail_with_core(texts, role)?;
    Some(format!("{shared}\n{body}"))
}

static BUILTIN_TEXTS: OnceLock<ModTexts> = OnceLock::new();

/// The built-in mod's texts, checked once through the one loader.
pub fn builtin_texts() -> &'static ModTexts {
    BUILTIN_TEXTS.get_or_init(|| {
        crate::builtin::builtin()
            .expect("the built-in mod passes its own loader")
            .texts
    })
}

static BUILTIN_SELECTION: OnceLock<crate::model::ModSelection> = OnceLock::new();

/// The built-in mod's record snapshot, checked once through the one loader.
pub fn builtin_selection() -> crate::model::ModSelection {
    BUILTIN_SELECTION
        .get_or_init(|| {
            crate::builtin::builtin()
                .expect("the built-in mod passes its own loader")
                .selection()
        })
        .clone()
}

/// The complete built-in L1 text for `role`.
pub fn builtin_l1(role: &str) -> Option<String> {
    complete_l1(builtin_texts(), role)
}

/// The complete built-in L2 details for `role`.
pub fn builtin_l2(role: &str) -> Option<String> {
    complete_l2(builtin_texts(), role)
}

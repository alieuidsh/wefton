//! Pair locale entries once. Only the reason and the two templates are
//! needed in the executable. Keep source tables available for validation.
use std::collections::BTreeMap;
use std::path::PathBuf;

// Only the fixed, checked-in inputs are part of a build.
macro_rules! tables {
    ($($path:literal),+ $(,)?) => {
        [$(($path, include_str!($path))),+]
    };
}

fn main() -> std::io::Result<()> {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut lengths = Vec::new();
    let mut text = String::new();
    let mut sources = String::from("&[");
    for (path, source) in tables![
        "../../assets/locales/text/incoming.json",
        "../../assets/locales/text/knowledge.json",
        "../../assets/locales/text/other.json",
        "../../assets/locales/text/review.json",
        "../../assets/locales/text/sandbox.json",
        "../../assets/locales/text/session.json",
        "../../assets/locales/text/setup.json",
        "../../assets/locales/text/state.json",
        "../../assets/locales/text/work.json",
    ] {
        println!("cargo:rerun-if-changed={path}");
        sources.push_str(&format!(
            "include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{path}\")),"
        ));

        // As before, an invalid table loses its translations. The source
        // tests report it. Key order breaks ties between equal patterns.
        let Ok(table) = serde_json::from_str::<BTreeMap<String, BTreeMap<String, String>>>(source)
        else {
            continue;
        };
        let (Some(en), Some(zh)) = (table.get("en"), table.get("zh-TW")) else {
            continue;
        };
        for (key, english) in en {
            if let Some(chinese) = zh.get(key) {
                let reason = key.split('#').next().unwrap_or_default();
                lengths.push([reason, english, chinese].map(|part| {
                    text.push_str(part);
                    u32::try_from(part.len()).expect("locale field fits in u32")
                }));
            }
        }
    }
    sources.push(']');
    std::fs::write(out.join("text_sources.rs"), sources)?;
    std::fs::write(out.join("text_lengths.rs"), format!("&{lengths:?}"))?;
    std::fs::write(out.join("text_pairs.txt"), text)
}

//! Component-family guard and dedicated attribution checks for `check-notice` (REL-NOTICE-01).
//!
//! Families that carry payloads beyond plain Rust bindings (grammars, model binaries,
//! native libraries) fail closed with `notice_unregistered_family` unless explicitly
//! registered here with verified license and attribution notice files.

use std::collections::BTreeMap;
use std::path::Path;

pub const TREE_SITTER_LICENSE_FILE: &str = "crates/code-index/LICENSE-TREE-SITTER";
pub const TREE_SITTER_NOTICE_FILE: &str = "crates/code-index/NOTICE";
const ATTRIBUTION_MAX_BYTES: u64 = 1024 * 1024;

fn read_attribution(path: &Path) -> std::io::Result<String> {
    let bytes = crate::notice_texts::read_bounded(path, ATTRIBUTION_MAX_BYTES)?;
    String::from_utf8(bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// Approved source-compiled tree-sitter crates with dedicated
/// attribution in `crates/code-index/NOTICE` and `crates/code-index/LICENSE-TREE-SITTER`.
/// Any OTHER `tree-sitter-*` crate still fails closed via `prefix:tree-sitter-` below.
pub const REGISTERED_TREE_SITTER_CRATES: &[&str] = &[
    "tree-sitter",
    "tree-sitter-language",
    "tree-sitter-rust",
    "tree-sitter-python",
    "tree-sitter-typescript",
    "tree-sitter-javascript",
    "tree-sitter-go",
    "tree-sitter-java",
    "tree-sitter-c",
    "tree-sitter-cpp",
    "tree-sitter-c-sharp",
];

/// Component families that fail closed until explicitly registered with their license source.
const UNREGISTERED_FAMILIES: &[&str] = &[
    "prefix:tree-sitter-",
    "prefix:openvino",
    "ort",
    "prefix:pdfium",
    "prefix:onnx",
    "playwright",
    "fantoccini",
    "thirtyfour",
    "headless_chrome",
    "wry",
    "tao",
    "webkit2gtk",
    "servo",
];

pub fn is_registered_tree_sitter(name: &str) -> bool {
    REGISTERED_TREE_SITTER_CRATES.contains(&name)
}

/// Return the blocking unregistered family rule if `name` belongs to an unapproved family.
pub fn family_of(name: &str) -> Option<&'static str> {
    if is_registered_tree_sitter(name)
        || matches!(
            name,
            "openvino"
                | "openvino-finder"
                | "openvino-sys"
                | "ort"
                | "ort-sys"
                | "pdfium-render"
                | "pdfium-sys"
                | "chromiumoxide"
                | "chromiumoxide_cdp"
                | "chromiumoxide_types"
                | "chromiumoxide_pdl"
        )
    {
        return None;
    }
    UNREGISTERED_FAMILIES.iter().find_map(|family| {
        if let Some(prefix) = family.strip_prefix("prefix:") {
            name.starts_with(prefix).then_some(*family)
        } else {
            (*family == name).then_some(*family)
        }
    })
}

/// Verify dedicated tree-sitter license text and attribution notice files whenever
/// any registered tree-sitter crate is present in the release closure.
pub fn verify_tree_sitter_attribution(
    root: &Path,
    shipped_ts: &BTreeMap<String, String>,
) -> Result<(), (&'static str, String, String)> {
    if shipped_ts.is_empty() {
        return Ok(());
    }
    let lic_path = root.join(TREE_SITTER_LICENSE_FILE);
    let lic_text = read_attribution(&lic_path).map_err(|e| {
        (
            "notice_attribution_missing",
            format!("cannot read {TREE_SITTER_LICENSE_FILE}: {e}"),
            format!("無法讀取 {TREE_SITTER_LICENSE_FILE}：{e}"),
        )
    })?;
    if !lic_text.contains("The MIT License")
        || !lic_text.contains("Permission is hereby granted, free of charge")
    {
        return Err((
            "notice_attribution_missing",
            format!("{TREE_SITTER_LICENSE_FILE} is not the MIT license text"),
            format!("{TREE_SITTER_LICENSE_FILE} 不是 MIT 授權文本"),
        ));
    }
    let notice_path = root.join(TREE_SITTER_NOTICE_FILE);
    let notice_text = read_attribution(&notice_path).map_err(|e| {
        (
            "notice_attribution_missing",
            format!("cannot read {TREE_SITTER_NOTICE_FILE}: {e}"),
            format!("無法讀取 {TREE_SITTER_NOTICE_FILE}：{e}"),
        )
    })?;
    for (name, version) in shipped_ts {
        let needle = format!("{name} {version}");
        if !notice_text.contains(&needle) {
            return Err((
                "notice_attribution_missing",
                format!("{TREE_SITTER_NOTICE_FILE} lacks attribution for `{needle}`"),
                format!("{TREE_SITTER_NOTICE_FILE} 缺少 `{needle}` 的授權聲明"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_guard_allows_registered_tree_sitter_and_blocks_unregistered() {
        for approved in REGISTERED_TREE_SITTER_CRATES {
            assert!(
                family_of(approved).is_none(),
                "{approved} must be registered"
            );
        }
        assert_eq!(family_of("tree-sitter-mock"), Some("prefix:tree-sitter-"));
        assert_eq!(family_of("tree-sitter-ruby"), Some("prefix:tree-sitter-"));
        assert!(family_of("openvino").is_none());
        assert!(family_of("openvino-sys").is_none());
        assert!(family_of("openvino-finder").is_none());
        assert!(family_of("openvino-unknown").is_some());
        assert!(family_of("ort").is_none());
        assert!(family_of("onnxruntime").is_some());
        assert!(family_of("pdfium-render").is_none());
        assert!(family_of("playwright").is_some());
        assert!(family_of("wry").is_some());
        assert!(family_of("serde").is_none());
        assert!(family_of("pdf_oxide").is_none());
        assert!(family_of("wryneck").is_none());
        assert!(family_of("my-ortho-tool").is_none());
    }
}

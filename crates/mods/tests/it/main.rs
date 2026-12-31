//! Byte-for-byte proof: for every role, the complete text the core assembles
//! from the built-in mod's style plus the core suffix equals the text the
//! program sent before mods existed.
//!
//! Fixtures under `data/base/` are the complete texts as reviewed (first the
//! texts before mods existed; changed together with the built-in mod since):
//! `l1_<role>.md` held the whole L1 prompt and `details_<page>.md` the whole
//! L2 page. `l2_details` joined shared and role pages with one `\n`, which
//! the expected values below reproduce exactly.

use std::path::PathBuf;
use wefton_mods::core::{builtin_l1, builtin_l2, builtin_texts};

fn base(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/base")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn builtin_l1_is_byte_for_byte_the_base_text() {
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let expected = base(&format!("l1_{role}.md"));
        assert_eq!(
            builtin_l1(role).unwrap(),
            expected,
            "L1 for {role} differs from the base commit"
        );
        // The style file alone is not the whole text: the core suffix applies.
        assert!(
            builtin_texts().roles[role].len() < expected.len(),
            "{role} style must be shorter than the complete text"
        );
    }
    assert_eq!(builtin_l1("leader"), None);
}

#[test]
fn builtin_l2_is_byte_for_byte_the_base_text() {
    let shared = base("details_shared.md");
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let expected = format!("{shared}\n{}", base(&format!("details_{role}.md")));
        assert_eq!(
            builtin_l2(role).unwrap(),
            expected,
            "L2 for {role} differs from the base commit"
        );
    }
    assert_eq!(builtin_l2("leader"), None);
}

fn core_file(path: &str) -> String {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("core")
        .join(path);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
}

#[test]
fn complete_texts_end_with_the_core_suffix() {
    // Every start path consumes these complete texts (the prepended L1 of a
    // first turn, the dispatcher pack's `rules.md`, the reviewer and
    // researcher first-turn L2 block, the on-demand L2 pages): each carries
    // the exact core file bytes after the mod's style.
    let shared_core = core_file("details/shared.md");
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let l1 = builtin_l1(role).unwrap();
        let role_core = core_file(&format!("roles/{role}.md"));
        assert!(
            l1.ends_with(&role_core),
            "{role} L1 does not end with its core file"
        );
        let style_len = l1.len() - role_core.len();
        assert_eq!(&builtin_texts().roles[role], &l1[..style_len]);
        let l2 = builtin_l2(role).unwrap();
        let page_core = core_file(&format!("details/{role}.md"));
        assert!(l2.contains(&shared_core), "{role} L2 lost the shared core");
        assert!(
            l2.ends_with(&page_core),
            "{role} L2 does not end with its role core"
        );
    }
}

#[test]
fn mod_style_without_final_newline_keeps_the_first_core_rule_separate() {
    let mut texts = builtin_texts().clone();
    texts.roles.insert("worker".into(), "last line".into());
    let assembled = wefton_mods::core::complete_l1(&texts, "worker").unwrap();
    assert!(assembled.starts_with("last line\n- [l1.directives "));
}

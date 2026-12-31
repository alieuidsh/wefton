//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_skill_rules::format as f;

fn tree() -> f::SkillTree {
    f::SkillTree {
        directory_name: "sample".to_string(),
        skill_md: b"body".to_vec(),
        resources: vec![],
        source_revision: "fixture".to_string(),
    }
}

fn registry() -> f::FieldRegistry {
    f::FieldRegistry {
        revision: "fixture".to_string(),
        vendor_fields: vec![],
    }
}

fn frontmatter() -> f::SkillFrontmatter {
    f::SkillFrontmatter {
        name: "sample".to_string(),
        description: "sample".to_string(),
        license: None,
        compatibility: None,
        metadata: BTreeMap::new(),
        allowed_tools: None,
        extensions: BTreeMap::new(),
    }
}

fn assert_not_deferred(err: &wefton_foundation::core_error::WeftonError) {
    assert_ne!(err.code, ErrorCode::Unsupported);
    assert_ne!(err.message, "not supported in this release");
}

#[test]
fn f_skill_rules_142_o2_format_production_refusals() {
    let prod = harness::Prod::new();
    assert_eq!(prod.binding(), harness::Binding::Production);
    // N07-SKILL-FORMAT implements the seam: the same calls the old
    // deferral test asserted as Unsupported now fail with one precise
    // InvalidInput refusal (raw body has no front-matter delimiters).
    let err = f::normalize(&tree(), &registry()).expect_err("raw body has no delimiters");
    assert_not_deferred(&err);
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "skill_format_missing_delimiters".to_string()
        ))
    );
    // "sample" is not a valid description (no use-when clause), so this
    // fails -- with a precise refusal, not a deferral.
    let err =
        f::validate_frontmatter(&frontmatter(), "other").expect_err("the folder has another name");
    assert_not_deferred(&err);
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(f::validate_resource_path("references/sample.md").is_ok());
    let err = f::validate_resource_path("../escape.md").expect_err("must refuse");
    assert_not_deferred(&err);
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let hash = f::version_hash(b"body", &[]).expect("version_hash works");
    assert_eq!(hash.len(), 64);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(f::max_name_chars().expect("max_name_chars works"), 64);
    assert_eq!(
        f::max_frontmatter_description_chars().expect("max_frontmatter_description_chars works"),
        wefton_skill_rules::format::MAX_DESCRIPTION_CHARS
    );
    assert_eq!(f::max_compatibility_chars().expect("works"), 500);
    let registry = f::embedded_field_registry().expect("embedded registry works");
    assert!(!registry.revision.is_empty());
    let template = f::new_skill_template().expect("template works");
    assert!(template.starts_with("---\n"));
}

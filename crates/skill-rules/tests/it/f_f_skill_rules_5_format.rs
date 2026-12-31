//! ACCEPTANCE:
use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_skill_rules::format as f;
use wefton_skill_rules::format::MAX_DESCRIPTION_CHARS;

/// Pinned stable hash of the approved `new-skill` template (no resources).
const TEMPLATE_VERSION_HASH: &str =
    "a17d5205a3abaae459ab3986c068a4fcab2e5565ac7edc964058a834b52eb86e";

fn valid_fields() -> String {
    "name: sample\ndescription: Does X; use when Y happens\n".to_string()
}

fn skill_md(fields_yaml: &str, body: &str) -> Vec<u8> {
    format!("---\n{fields_yaml}---\n{body}").into_bytes()
}

fn tree(directory_name: &str, skill_md: Vec<u8>, resources: Vec<f::SkillResource>) -> f::SkillTree {
    f::SkillTree {
        directory_name: directory_name.to_string(),
        skill_md,
        resources,
        source_revision: "fixture".to_string(),
    }
}

fn live_registry() -> f::FieldRegistry {
    f::embedded_field_registry().expect("embedded registry parses")
}

fn resource(path: &str, bytes: usize) -> f::SkillResource {
    f::SkillResource {
        relative_path: path.to_string(),
        content: vec![b'x'; bytes],
        executable: false,
    }
}

fn reason(err: &WeftonError) -> &str {
    match err.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        other => panic!("reason detail is not a string: {other:?}"),
    }
}

fn zh(err: &WeftonError) -> &str {
    match err.details.get("message_zh") {
        Some(JsonValue::String(message)) => message,
        other => panic!("message_zh detail is not a string: {other:?}"),
    }
}

fn assert_refusal(err: &WeftonError, code: ErrorCode, expected_reason: &str) {
    assert_eq!(err.code, code, "wrong code for {expected_reason}");
    assert_eq!(reason(err), expected_reason);
    assert!(!err.message.is_empty(), "EN text missing");
    assert!(!zh(err).is_empty(), "zh-TW text missing");
}

#[test]
fn template_normalizes_with_pinned_hash() {
    let template = f::new_skill_template().expect("template returns text");
    assert!(template.starts_with("---\n"), "template has delimiters");
    let registry = live_registry();
    let input = tree("new-skill", template.into_bytes(), vec![]);
    let normalized = f::normalize(&input, &registry).expect("template normalizes");
    assert_eq!(normalized.frontmatter.name, "new-skill");
    assert_eq!(normalized.body, "\n# Skill\n");
    assert!(normalized.stripped_field_names.is_empty());
    assert!(normalized.resources.is_empty());
    assert_eq!(normalized.registry_revision, registry.revision);
    assert_eq!(normalized.source_revision, "fixture");
    assert_eq!(normalized.version_hash, TEMPLATE_VERSION_HASH);
}

#[test]
fn hash_stable_reorder_invariant_byte_sensitive() {
    let registry = live_registry();
    let md = skill_md(&valid_fields(), "body\n");
    let a = f::SkillResource {
        relative_path: "b/second.md".to_string(),
        content: b"two".to_vec(),
        executable: false,
    };
    let b = f::SkillResource {
        relative_path: "a/first.md".to_string(),
        content: b"one".to_vec(),
        executable: false,
    };
    let first = f::normalize(
        &tree("sample", md.clone(), vec![a.clone(), b.clone()]),
        &registry,
    )
    .expect("normalizes");
    let second = f::normalize(
        &tree("sample", md.clone(), vec![b.clone(), a.clone()]),
        &registry,
    )
    .expect("normalizes");
    assert_eq!(first.version_hash, second.version_hash);
    let direct = f::version_hash(&md, &[a.clone(), b.clone()]).expect("hashes");
    assert_eq!(direct, first.version_hash);
    let mut changed_md = md.clone();
    let last = changed_md.len() - 1;
    changed_md[last] ^= 0x01;
    let changed = f::normalize(
        &tree("sample", changed_md, vec![a.clone(), b.clone()]),
        &registry,
    )
    .expect("normalizes");
    assert_ne!(changed.version_hash, first.version_hash);
    let mut changed_res = vec![a.clone(), b.clone()];
    changed_res[0].content[0] ^= 0x01;
    let changed_res_hash = f::version_hash(&md, &changed_res).expect("hashes");
    assert_ne!(changed_res_hash, first.version_hash);
    // Other line ends are other bytes: an approval is over exactly what is read.
    let text = String::from_utf8(md.clone()).unwrap();
    for ends in ["\r\n", "\r"] {
        let other = text.replace('\n', ends);
        assert_ne!(
            f::version_hash(other.as_bytes(), &[a.clone(), b.clone()]).expect("hashes"),
            first.version_hash,
            "{ends:?}"
        );
    }
}

#[test]
fn version_hash_framing_no_collision_across_resource_split() {
    // Reviewer case (RV-N07-SKILL-FORMAT-CDX): with NUL-separated hashing,
    // one resource `a` holding `x\0b\0\0y` hashed identically to two
    // resources `a` = `x` and `b` = `y`. Length-prefix framing must
    // give the two distinct resource sets distinct version hashes.
    let registry = live_registry();
    let md = skill_md(&valid_fields(), "body\n");
    let single = vec![f::SkillResource {
        relative_path: "a".to_string(),
        content: b"x\x00b\x00\x00y".to_vec(),
        executable: false,
    }];
    let split = vec![
        f::SkillResource {
            relative_path: "a".to_string(),
            content: b"x".to_vec(),
            executable: false,
        },
        f::SkillResource {
            relative_path: "b".to_string(),
            content: b"y".to_vec(),
            executable: false,
        },
    ];
    let one = f::normalize(&tree("sample", md.clone(), single), &registry)
        .expect("normalizes")
        .version_hash;
    let two = f::normalize(&tree("sample", md, split), &registry)
        .expect("normalizes")
        .version_hash;
    assert_ne!(one, two, "distinct resource sets share one version hash");
}

#[test]
fn table_name_description_compatibility() {
    let registry = live_registry();
    let over_name = "n".repeat(f::MAX_NAME_CHARS + 1);
    let long_valid_description = format!("Does X; use when {}", "Y".repeat(MAX_DESCRIPTION_CHARS));
    assert!(long_valid_description.chars().count() > MAX_DESCRIPTION_CHARS);
    let over_compat = "c".repeat(f::MAX_COMPATIBILITY_CHARS + 1);
    let cases: Vec<(String, &str, ErrorCode, &str)> = vec![
        (
            format!("name: {over_name}\ndescription: Does X; use when Y\n"),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_name_too_long",
        ),
        (
            "name: Bad_Name\ndescription: Does X; use when Y\n".to_string(),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_invalid_name",
        ),
        (
            "name: UPPER\ndescription: Does X; use when Y\n".to_string(),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_invalid_name",
        ),
        (
            "name: has space\ndescription: Does X; use when Y\n".to_string(),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_invalid_name",
        ),
        (
            "name: sample\ndescription: Does X; use when Y\n".to_string(),
            "other",
            ErrorCode::InvalidInput,
            "skill_format_name_mismatch",
        ),
        (
            format!("name: sample\ndescription: {long_valid_description}\n"),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_description_too_long",
        ),
        (
            "name: sample\ndescription: [not, text]\n".to_string(),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_description_invalid",
        ),
        (
            format!(
                "name: sample\ndescription: Does X; use when Y\ncompatibility: {over_compat}\n"
            ),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_compatibility_too_long",
        ),
        (
            "name: [unclosed\ndescription: Does X; use when Y\n".to_string(),
            "sample",
            ErrorCode::InvalidInput,
            "skill_format_invalid_yaml",
        ),
    ];
    for (fields, dir, code, expected_reason) in cases {
        let err = f::normalize(&tree(dir, skill_md(&fields, "body\n"), vec![]), &registry)
            .expect_err("must refuse");
        assert_refusal(&err, code, expected_reason);
    }
    // The open format asks for no wording: a plain description is accepted.
    let plain = "name: sample\ndescription: Does X without a trigger\n";
    f::normalize(
        &tree("sample", skill_md(plain, "body\n"), vec![]),
        &registry,
    )
    .unwrap();
    // Missing delimiters: two shapes.
    for raw in ["just body, no front matter\n", "---\nname: sample\n"] {
        let err = f::normalize(&tree("sample", raw.as_bytes().to_vec(), vec![]), &registry)
            .expect_err("must refuse");
        assert_refusal(
            &err,
            ErrorCode::InvalidInput,
            "skill_format_missing_delimiters",
        );
    }
    // Missing required fields.
    let err = f::normalize(
        &tree(
            "sample",
            skill_md("description: Does X; use when Y\n", "body\n"),
            vec![],
        ),
        &registry,
    )
    .expect_err("must refuse");
    assert_refusal(&err, ErrorCode::InvalidInput, "skill_format_missing_name");
    let err = f::normalize(
        &tree("sample", skill_md("name: sample\n", "body\n"), vec![]),
        &registry,
    )
    .expect_err("must refuse");
    assert_refusal(
        &err,
        ErrorCode::InvalidInput,
        "skill_format_missing_description",
    );
    // Refusal text never interpolates the raw input.
    let err = f::normalize(
        &tree(
            "sample",
            skill_md(
                "name: evil-probe-xyz\ndescription: Does X; use when Y\n",
                "body\n",
            ),
            vec![],
        ),
        &registry,
    )
    .expect_err("must refuse");
    assert_refusal(&err, ErrorCode::InvalidInput, "skill_format_name_mismatch");
    assert!(
        !err.message.contains("evil-probe-xyz") && !zh(&err).contains("evil-probe-xyz"),
        "raw input leaked into diagnostics"
    );
    // Exact bilingual text for one representative refusal.
    let err = f::normalize(
        &tree("sample", b"no delimiters\n".to_vec(), vec![]),
        &registry,
    )
    .expect_err("must refuse");
    assert_eq!(
        err.message,
        "Skill SKILL.md is missing front-matter delimiters; no skill was written."
    );
    assert_eq!(
        zh(&err),
        "技能 SKILL.md 缺少 front-matter 分隔線；未寫入任何內容。"
    );
}

#[test]
fn unknown_field_stripped_and_vendor_field_kept() {
    let registry = live_registry();
    let fields = format!("{}x-custom: 1\n", valid_fields());
    let normalized = f::normalize(
        &tree("sample", skill_md(&fields, "body\n"), vec![]),
        &registry,
    )
    .expect("unknown fields do not refuse");
    assert_eq!(
        normalized.stripped_field_names,
        vec!["x-custom".to_string()]
    );
    assert!(normalized.frontmatter.extensions.is_empty());
    let vendor_registry = f::FieldRegistry {
        revision: "fixture".to_string(),
        vendor_fields: vec!["x-vendor".to_string()],
    };
    let fields = format!("{}x-vendor: true\nx-custom: 1\n", valid_fields());
    let normalized = f::normalize(
        &tree("sample", skill_md(&fields, "body\n"), vec![]),
        &vendor_registry,
    )
    .expect("vendor fields do not refuse");
    assert_eq!(
        normalized.stripped_field_names,
        vec!["x-custom".to_string()]
    );
    assert_eq!(
        normalized.frontmatter.extensions.get("x-vendor"),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn table_resource_paths_refused() {
    for raw in [
        "../x",
        "/etc/x",
        "C:\\x",
        "\\srv\\x",
        "a/../../x",
        "x\0y",
        "",
        "a//b",
        "a/",
        ".",
    ] {
        let err = f::validate_resource_path(raw).expect_err("must refuse");
        assert_refusal(
            &err,
            ErrorCode::InvalidInput,
            "skill_format_resource_outside_root",
        );
    }
    assert!(f::validate_resource_path("references/sample.md").is_ok());
    assert!(f::validate_resource_path("a/./b").is_ok());
    // Duplicate after normalization: `a/./b` and `a/b` are the same entry.
    let registry = live_registry();
    let err = f::normalize(
        &tree(
            "sample",
            skill_md(&valid_fields(), "body\n"),
            vec![resource("a/./b", 1), resource("a/b", 1)],
        ),
        &registry,
    )
    .expect_err("must refuse");
    assert_refusal(
        &err,
        ErrorCode::InvalidInput,
        "skill_format_duplicate_resource",
    );
    // Normalization folds `./` away.
    let normalized = f::normalize(
        &tree(
            "sample",
            skill_md(&valid_fields(), "body\n"),
            vec![resource("a/./b", 1)],
        ),
        &registry,
    )
    .expect("dot segment normalizes");
    assert_eq!(normalized.resources[0].relative_path, "a/b");
}

#[test]
fn resource_count_and_size_caps() {
    let registry = live_registry();
    let at_cap: Vec<f::SkillResource> = (0..f::MAX_RESOURCES)
        .map(|i| resource(&format!("r{i}.md"), 1))
        .collect();
    assert_eq!(at_cap.len(), 512);
    f::normalize(
        &tree("sample", skill_md(&valid_fields(), "body\n"), at_cap),
        &registry,
    )
    .expect("at-cap count validates");
    let over_cap: Vec<f::SkillResource> = (0..f::MAX_RESOURCES + 1)
        .map(|i| resource(&format!("r{i}.md"), 1))
        .collect();
    let err = f::normalize(
        &tree("sample", skill_md(&valid_fields(), "body\n"), over_cap),
        &registry,
    )
    .expect_err("must refuse");
    assert_refusal(
        &err,
        ErrorCode::LimitExceeded,
        "skill_format_too_many_resources",
    );
    f::normalize(
        &tree(
            "sample",
            skill_md(&valid_fields(), "body\n"),
            vec![resource("big.bin", f::MAX_RESOURCE_BYTES)],
        ),
        &registry,
    )
    .expect("at-cap size validates");
    let err = f::normalize(
        &tree(
            "sample",
            skill_md(&valid_fields(), "body\n"),
            vec![resource("big.bin", f::MAX_RESOURCE_BYTES + 1)],
        ),
        &registry,
    )
    .expect_err("must refuse");
    assert_refusal(
        &err,
        ErrorCode::LimitExceeded,
        "skill_format_resource_too_large",
    );
}

#[test]
fn max_getters_share_single_owners() {
    assert_eq!(f::max_name_chars().expect("max name"), 64);
    assert_eq!(f::max_name_chars().expect("max name"), f::MAX_NAME_CHARS);
    assert_eq!(
        f::max_frontmatter_description_chars().expect("max description"),
        MAX_DESCRIPTION_CHARS
    );
    assert_eq!(
        f::max_compatibility_chars().expect("max compatibility"),
        500
    );
    assert_eq!(
        f::max_compatibility_chars().expect("max compatibility"),
        f::MAX_COMPATIBILITY_CHARS
    );
}

#[test]
fn embedded_registry_and_template() {
    let registry = f::embedded_field_registry().expect("embedded registry");
    assert!(
        registry.vendor_fields.is_empty(),
        "vendor_fields.json has no fields"
    );
    assert!(!registry.revision.is_empty());
    use sha2::Digest as _;
    let raw = include_str!("../../../../assets/skills/vendor_fields.json");
    let expected: String = sha2::Sha256::digest(raw.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(registry.revision, expected);
    let template = f::new_skill_template().expect("template");
    assert_eq!(
        template,
        "---\nname: new-skill\ndescription: Describes what this skill does; use when a task matches this skill.\n---\n\n# Skill\n"
    );
}

#[test]
fn validate_frontmatter_direct() {
    let mut fm = f::SkillFrontmatter {
        name: "sample".to_string(),
        description: "Does X; use when Y happens".to_string(),
        license: None,
        compatibility: None,
        metadata: BTreeMap::new(),
        allowed_tools: None,
        extensions: BTreeMap::new(),
    };
    assert!(f::validate_frontmatter(&fm, "sample").is_ok());
    let err = f::validate_frontmatter(&fm, "other").expect_err("must refuse");
    assert_refusal(&err, ErrorCode::InvalidInput, "skill_format_name_mismatch");
    fm.name = "HAS_CAPS".to_string();
    let err = f::validate_frontmatter(&fm, "HAS_CAPS").expect_err("must refuse");
    assert_refusal(&err, ErrorCode::InvalidInput, "skill_format_invalid_name");
    fm.name = "sample".to_string();
    fm.compatibility = Some("c".repeat(f::MAX_COMPATIBILITY_CHARS + 1));
    let err = f::validate_frontmatter(&fm, "sample").expect_err("must refuse");
    assert_refusal(
        &err,
        ErrorCode::InvalidInput,
        "skill_format_compatibility_too_long",
    );
}

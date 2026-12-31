//! ACCEPTANCE:
use wefton_session_rules::role_context::data_rule::CONTENT_IS_DATA_RULE;
use wefton_session_rules::role_context::{
    DEFAULT_INLINE_CAP_CHARS, DEFAULT_PACK_CEILING_BYTES, MustRead, MustReadKind, PackInput,
    render_pack, rights_of,
};

fn pack_input(role: &str, with_must_read: bool) -> PackInput {
    let mut must_read = Vec::new();
    let mut required = Vec::new();
    if with_must_read {
        must_read.push(MustRead {
            kind: MustReadKind::SpecFile,
            label: "spec.md".into(),
            body: "spec body".into(),
            rest: Some("spec.md".into()),
        });
        required.push(MustReadKind::SpecFile);
    }
    PackInput {
        role: role.into(),
        project_id: "p".into(),
        agent_id: "a".into(),
        rights: rights_of(role),
        fields: vec![("field".into(), "value".into())],
        dead_ends: None,
        must_read,
        required,
        index: Vec::new(),
        inline_cap_chars: DEFAULT_INLINE_CAP_CHARS,
        pack_ceiling_bytes: DEFAULT_PACK_CEILING_BYTES,
    }
}

#[test]
fn opt_o21_content_is_data_acceptance() {
    // Extra bytes: the sentence itself plus the newline separating it from the head line.
    assert_eq!(CONTENT_IS_DATA_RULE.len(), 153);
    for role in ["worker", "engineer", "reviewer", "researcher", "dispatcher"] {
        for with_must_read in [false, true] {
            let pack = render_pack(&pack_input(role, with_must_read));
            let head_prefix = format!("Context pack (role: {role})\n{CONTENT_IS_DATA_RULE}");
            assert!(
                pack.starts_with(&head_prefix),
                "role={role} must_read={with_must_read} pack must start with head+rule, got: {pack}"
            );
            assert_eq!(
                pack.matches(CONTENT_IS_DATA_RULE).count(),
                1,
                "role={role} must_read={with_must_read} rule must occur exactly once"
            );
            assert!(
                pack.len() <= DEFAULT_PACK_CEILING_BYTES,
                "role={role} pack exceeds default ceiling: {}",
                pack.len()
            );
        }
    }

    // Head-position rule: a must-read body containing the sentence itself does not
    // move the rule. The lint identifies the head occurrence by its exact prefix
    // position (offset of the first line), not by counting substrings in the pack.
    let mut input = pack_input("worker", false);
    input.must_read.push(MustRead {
        kind: MustReadKind::SpecFile,
        label: "spec.md".into(),
        body: format!("quoted: {CONTENT_IS_DATA_RULE}"),
        rest: Some("spec.md".into()),
    });
    input.required = vec![MustReadKind::SpecFile];
    let pack = render_pack(&input);
    let head_line = "Context pack (role: worker)\n";
    assert!(pack.starts_with(head_line), "{pack}");
    let rule_at_head = &pack[head_line.len()..];
    assert!(
        rule_at_head.starts_with(CONTENT_IS_DATA_RULE),
        "head occurrence must be the rule even when body quotes it: {pack}"
    );
    assert_eq!(pack.find(CONTENT_IS_DATA_RULE), Some(head_line.len()));
}

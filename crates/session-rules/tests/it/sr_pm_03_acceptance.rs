//! ACCEPTANCE: single-limit importance-ordered pack.
use wefton_session_rules::role_context::data_rule::CONTENT_IS_DATA_RULE;
use wefton_session_rules::role_context::{
    CEILING_MARKER_PREFIX, DEFAULT_PACK_CEILING_BYTES, MustRead, MustReadKind, PackInput, render,
    render_pack, rights_of,
};

fn input(fields: Vec<(String, String)>) -> PackInput {
    PackInput {
        role: "worker".into(),
        project_id: "p".into(),
        agent_id: "a".into(),
        rights: rights_of("worker"),
        fields,
        dead_ends: None,
        must_read: Vec::new(),
        required: Vec::new(),
        index: Vec::new(),
        inline_cap_chars: 8000,
        pack_ceiling_bytes: DEFAULT_PACK_CEILING_BYTES,
    }
}

fn expected_full(fields: &[(String, String)]) -> String {
    let mut lines = vec![
        "Context pack (role: worker)".to_string(),
        CONTENT_IS_DATA_RULE.to_string(),
    ];
    for (key, value) in fields {
        lines.push(format!("{key}: {value}"));
    }
    lines.join("\n")
}

#[test]
fn undersize_pack_rendered_whole_with_no_marker() {
    let fields = vec![("a".to_string(), "x".repeat(100))];
    let pack = input(fields.clone());
    let rendered = render_pack(&pack);
    assert_eq!(rendered, expected_full(&fields));
    assert!(!rendered.contains("truncated"), "{rendered}");
    assert!(!rendered.contains("PACK_PAGE_"), "{rendered}");
}

#[test]
fn chinese_6000_chars_renders_whole_without_page_cut_or_utf8_split() {
    let text = "中".repeat(6000);
    assert_eq!(text.len(), 18000);
    let rendered = render_pack(&input(vec![("brief".into(), text.clone())]));
    assert!(rendered.contains(&text), "6000 CJK chars must stay whole");
    assert!(!rendered.contains("PACK_PAGE_"), "{rendered}");
    assert!(!rendered.contains("[cut]"), "{rendered}");
    assert!(rendered.len() <= DEFAULT_PACK_CEILING_BYTES);
}

#[test]
fn fields_precede_bodies_and_large_diff_yields_to_verdict() {
    let mut pack = input(vec![
        ("task".into(), "task-1".into()),
        ("report".into(), "all checks green".into()),
        ("diff_range".into(), "base..tip".into()),
        ("copy".into(), "/work".into()),
    ]);
    pack.role = "reviewer".into();
    pack.pack_ceiling_bytes = 16384;
    pack.must_read.push(MustRead {
        kind: MustReadKind::Diff,
        label: "diff".into(),
        body: "d".repeat(60_000),
        rest: Some("/tmp/worker-review.diff".into()),
    });
    pack.must_read.push(MustRead {
        kind: MustReadKind::PreviousVerdict,
        label: "previous_verdict".into(),
        body: "v".repeat(2000),
        rest: None,
    });
    let rendered = render_pack(&pack);
    assert!(rendered.len() <= 16384, "len={}", rendered.len());
    for field in [
        "task: task-1",
        "report: all checks green",
        "diff_range: base..tip",
        "copy: /work",
    ] {
        assert!(rendered.contains(field), "missing {field}: {rendered}");
    }
    assert!(
        rendered.contains(&"v".repeat(2000)),
        "previous_verdict must stay whole"
    );
    assert!(
        rendered.find("report: all checks green").unwrap() < rendered.find("diff: ").unwrap(),
        "fields must precede must-read bodies"
    );
    assert!(
        rendered.contains("/tmp/worker-review.diff"),
        "shortened diff must point to working path"
    );
    assert!(!rendered.contains("PACK_PAGE_"), "{rendered}");
}

#[test]
fn a_pack_says_what_it_left_out_as_values() {
    // The words of both marks, quoted in a field, mean nothing.
    let quoted = format!("{CEILING_MARKER_PREFIX}9 bytes) x: rest at rest not stored");
    let mut pack = input(vec![("f0".into(), quoted)]);
    let whole = render(&pack);
    assert!(!whole.cut_at_ceiling && !whole.rest_not_stored);
    pack.must_read.push(MustRead {
        kind: MustReadKind::Task,
        label: "task".into(),
        body: "t".repeat(pack.inline_cap_chars + 1),
        rest: None,
    });
    assert!(render(&pack).rest_not_stored);
    pack.must_read.last_mut().unwrap().rest = Some("/tmp/task.txt".into());
    assert!(!render(&pack).rest_not_stored);
    pack.pack_ceiling_bytes = 64;
    assert!(render(&pack).cut_at_ceiling);
}

#[test]
fn ceiling_marker_states_total_bytes_when_fields_alone_exceed_ceiling() {
    let mut pack = input(vec![
        ("f0".into(), "x".repeat(30_000)),
        ("f1".into(), "y".repeat(30_000)),
    ]);
    pack.pack_ceiling_bytes = 16384;
    let rendered = render_pack(&pack);
    assert_eq!(rendered.len(), 16384, "len={}", rendered.len());
    assert!(rendered.contains(CEILING_MARKER_PREFIX), "{rendered}");
    assert!(!rendered.contains("PACK_PAGE_"), "{rendered}");
}

use wefton_session_rules::role_context::data_rule::CONTENT_IS_DATA_RULE;
use wefton_session_rules::role_context::{
    CEILING_MARKER_PREFIX, DEFAULT_PACK_CEILING_BYTES, IndexItem, MustRead, MustReadKind,
    PackInput, is_spec_path, render_pack, render_pack_uncapped, rights_of, validate_tiers,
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

#[test]
fn is_spec_path_handles_non_ascii_names() {
    assert!(!is_spec_path("/proj/docs/é€-notes.md"));
    assert!(!is_spec_path("/proj/spéc-notes.md"));
    assert!(is_spec_path("/proj/SPEC-讨论.md"));
    assert!(is_spec_path("/proj/specs/说明.md"));
}

fn spec_part(body: &str, rest: &str) -> MustRead {
    MustRead {
        kind: MustReadKind::SpecFile,
        label: rest.into(),
        body: body.into(),
        rest: Some(rest.into()),
    }
}

#[test]
fn render_pack_shape_and_order() {
    let pack = render_pack(&input(vec![
        ("a".into(), "one\ntwo".into()),
        ("b".into(), "three".into()),
    ]));
    assert_eq!(
        pack,
        format!("Context pack (role: worker)\n{CONTENT_IS_DATA_RULE}\na: one\n  two\nb: three")
    );
}

#[test]
fn fields_are_never_silently_cut_at_4096_and_keep_utf8() {
    let long = input(vec![("a".into(), "x".repeat(10000))]);
    let pack = render_pack(&long);
    assert!(
        pack.contains(&"x".repeat(10000)),
        "field was cut: {}",
        pack.len()
    );
    assert!(!pack.contains("[cut]"), "{pack}");
    assert!(!pack.contains("[pack truncated at"), "{pack}");

    let chinese_body = "中".repeat(6000);
    let chinese = input(vec![("brief".into(), chinese_body.clone())]);
    let pack = render_pack(&chinese);
    assert!(pack.contains(&chinese_body), "chinese field was cut");
    assert!(!pack.contains("[cut]"), "{pack}");
}

#[test]
fn fields_precede_must_read_bodies_and_index() {
    let mut pack = input(vec![
        ("task".into(), "t1".into()),
        ("report".into(), "TASK_REPORT t1: done".into()),
        ("diff_range".into(), "aaa..bbb".into()),
    ]);
    pack.must_read
        .push(spec_part(&"s".repeat(10000), "specs/spec-1.md"));
    pack.index.push(IndexItem {
        path: "docs/notes.md".into(),
        kind_label: "related file".into(),
        bytes: Some(123),
    });
    let rendered = render_pack(&pack);
    let task_at = rendered.find("task: t1").unwrap();
    let report_at = rendered.find("report: TASK_REPORT t1: done").unwrap();
    let range_at = rendered.find("diff_range: aaa..bbb").unwrap();
    let spec_at = rendered.find("specs/spec-1.md: s").unwrap();
    let index_at = rendered
        .find("docs/notes.md - related file, 123 bytes")
        .unwrap();
    let rest_index_at = rendered
        .find("specs/spec-1.md - rest of specs/spec-1.md (8000/10000 chars inline, 10000 bytes total)")
        .unwrap();
    assert!(
        task_at < report_at && report_at < range_at && range_at < spec_at && spec_at < index_at,
        "{rendered}"
    );
    assert!(index_at < rest_index_at, "{rendered}");
}

#[test]
fn inline_cap_renders_exactly_cap_chars_plus_truncation_line() {
    let body = "x".repeat(20000);
    let mut pack = input(Vec::new());
    pack.must_read.push(spec_part(&body, "/proj/spec.md"));
    let rendered = render_pack(&pack);
    let shown = "x".repeat(8000);
    assert!(
        rendered.contains(&format!(
            "{shown}\n... truncated: 8000/20000 chars; rest at /proj/spec.md"
        )),
        "{rendered}"
    );
    assert!(!rendered.contains(&"x".repeat(8001)));
}

#[test]
fn inline_cap_does_not_split_multibyte_char() {
    let mut body = "a".repeat(7999);
    body.push('中');
    body.push_str(&"b".repeat(12000));
    assert_eq!(body.chars().count(), 20000);
    let mut pack = input(Vec::new());
    pack.must_read.push(spec_part(&body, "/proj/spec.md"));
    let rendered = render_pack(&pack);
    let head = format!("{}中", "a".repeat(7999));
    assert!(
        rendered.contains(&format!(
            "{head}\n... truncated: 8000/20000 chars; rest at /proj/spec.md"
        )),
        "{rendered}"
    );
    assert!(rendered.is_char_boundary(rendered.len()));
}

#[test]
fn inline_cap_custom_config_honoured() {
    let mut pack = input(Vec::new());
    pack.inline_cap_chars = 1000;
    pack.must_read
        .push(spec_part(&"y".repeat(5000), "/proj/spec.md"));
    let rendered = render_pack(&pack);
    assert!(
        rendered.contains("... truncated: 1000/5000 chars; rest at /proj/spec.md"),
        "{rendered}"
    );
    assert!(!rendered.contains(&"y".repeat(1001)));
}

#[test]
fn inline_cap_under_cap_inlined_whole() {
    let mut pack = input(Vec::new());
    pack.must_read
        .push(spec_part("whole body", "/proj/spec.md"));
    let rendered = render_pack(&pack);
    assert!(rendered.contains("whole body"), "{rendered}");
    assert!(
        rendered.contains("... truncated: 10/10 chars; rest at /proj/spec.md"),
        "{rendered}"
    );
    assert!(!rendered.contains("rest of /proj/spec.md"), "{rendered}");
}

#[test]
fn inline_cap_no_path_says_rest_not_stored() {
    let mut pack = input(Vec::new());
    pack.must_read.push(MustRead {
        kind: MustReadKind::PreviousVerdict,
        label: "previous_verdict".into(),
        body: "v".repeat(20000),
        rest: None,
    });
    let rendered = render_pack(&pack);
    assert!(
        rendered.contains("... truncated: 8000/20000 chars; rest at rest not stored"),
        "{rendered}"
    );
}

#[test]
fn index_line_has_path_description_size_and_no_body() {
    let mut pack = input(Vec::new());
    pack.index.push(IndexItem {
        path: "/proj/crates/a.rs".into(),
        kind_label: "related file".into(),
        bytes: Some(12),
    });
    pack.index.push(IndexItem {
        path: "/proj/big.bin".into(),
        kind_label: "related file".into(),
        bytes: None,
    });
    let rendered = render_pack(&pack);
    assert!(
        rendered.contains("/proj/crates/a.rs - related file, 12 bytes"),
        "{rendered}"
    );
    assert!(
        rendered.contains("/proj/big.bin - related file, size unknown"),
        "{rendered}"
    );
    assert!(!rendered.contains("secret-body"), "{rendered}");
}

#[test]
fn validator_rejects_must_read_only_in_index() {
    let mut only_index = input(Vec::new());
    only_index.required = vec![MustReadKind::SpecFile];
    only_index.index.push(IndexItem {
        path: "/proj/spec-auth.md".into(),
        kind_label: "related file".into(),
        bytes: Some(9),
    });
    assert!(is_spec_path("/proj/spec-auth.md"));
    assert_eq!(
        validate_tiers(&only_index, &[MustReadKind::SpecFile]),
        Err(MustReadKind::SpecFile)
    );
    let rendered = render_pack(&only_index);
    assert!(
        rendered.contains("pack error: must-read spec missing inline"),
        "{rendered}"
    );
    let no_diff = input(Vec::new());
    assert_eq!(
        validate_tiers(&no_diff, &[MustReadKind::Diff]),
        Err(MustReadKind::Diff)
    );
    let mut ok = input(Vec::new());
    ok.required = vec![MustReadKind::SpecFile, MustReadKind::Diff];
    ok.must_read.push(spec_part("body", "/proj/spec-auth.md"));
    ok.must_read.push(MustRead {
        kind: MustReadKind::Diff,
        label: "diff".into(),
        body: "d".into(),
        rest: None,
    });
    assert_eq!(
        validate_tiers(&ok, &[MustReadKind::SpecFile, MustReadKind::Diff]),
        Ok(())
    );
    let rendered = render_pack(&ok);
    assert!(!rendered.contains("pack error"), "{rendered}");
}

#[test]
fn pack_ceiling_demotes_diff_before_previous_verdict() {
    fn reviewer_pack(ceiling: usize) -> PackInput {
        let mut pack = input(vec![("task".into(), "t1".into())]);
        pack.role = "reviewer".into();
        pack.pack_ceiling_bytes = ceiling;
        pack.must_read.push(MustRead {
            kind: MustReadKind::Diff,
            label: "diff".into(),
            body: "d".repeat(5000),
            rest: Some("git diff aaa..bbb (in your copy)".into()),
        });
        pack.must_read.push(MustRead {
            kind: MustReadKind::PreviousVerdict,
            label: "previous_verdict".into(),
            body: "v".repeat(2000),
            rest: None,
        });
        pack
    }
    let whole = render_pack(&reviewer_pack(DEFAULT_PACK_CEILING_BYTES));
    assert!(whole.contains(&"v".repeat(2000)), "{whole}");
    assert!(whole.contains(&"d".repeat(5000)), "{whole}");
    let tight = render_pack(&reviewer_pack(3500));
    assert!(tight.len() <= 3500, "{}", tight.len());
    assert!(
        tight.contains(&"v".repeat(2000)),
        "previous_verdict must stay whole: {tight}"
    );
    assert!(
        tight.contains("... truncated: 512/5000 chars; rest at git diff aaa..bbb (in your copy)"),
        "diff must demote first: {tight}"
    );
    let roomy = render_pack(&reviewer_pack(262144));
    assert!(roomy.contains(&"d".repeat(5000)), "{roomy}");
    let mut small = reviewer_pack(1900);
    small.must_read[1].body = "v".repeat(500);
    for i in 0..15 {
        small.index.push(IndexItem {
            path: format!("/proj/file-{i}.rs"),
            kind_label: "related file".into(),
            bytes: Some(10),
        });
    }
    let rendered = render_pack(&small);
    assert!(rendered.len() <= 1900, "{}", rendered.len());
    assert!(
        rendered.contains("index items omitted (pack ceiling)"),
        "{rendered}"
    );
}

#[test]
fn pack_ceiling_codex_case_forty_specs_fit() {
    let mut pack = input(Vec::new());
    pack.pack_ceiling_bytes = 16384;
    pack.required = vec![MustReadKind::SpecFile];
    for i in 0..40 {
        pack.must_read.push(spec_part(
            &"x".repeat(1000),
            &format!("/proj/spec-{i:02}.md"),
        ));
    }
    let rendered = render_pack(&pack);
    assert!(rendered.len() <= 16384, "{}", rendered.len());
    assert!(!rendered.contains(&"x".repeat(1000)), "{rendered}");
    assert!(rendered.contains("spec: rest at /proj/"), "{rendered}");
}

#[test]
fn pack_ceiling_holds_for_many_part_counts_and_ceilings() {
    for parts in [0usize, 1, 5, 20, 40, 60] {
        for ceiling in [16384usize, 20000, 49152, 262144] {
            let mut pack = input(Vec::new());
            pack.pack_ceiling_bytes = ceiling;
            pack.required = vec![
                MustReadKind::SpecFile,
                MustReadKind::Diff,
                MustReadKind::PreviousVerdict,
            ];
            for i in 0..parts {
                pack.must_read
                    .push(spec_part(&"y".repeat(1000), &format!("/proj/spec-{i}.md")));
            }
            pack.must_read.push(MustRead {
                kind: MustReadKind::Diff,
                label: "diff".into(),
                body: "d".repeat(3000),
                rest: Some("git diff aaa..bbb (in your copy)".into()),
            });
            pack.must_read.push(MustRead {
                kind: MustReadKind::PreviousVerdict,
                label: "previous_verdict".into(),
                body: "v".repeat(3000),
                rest: None,
            });
            for i in 0..8 {
                pack.index.push(IndexItem {
                    path: format!("/proj/file-{i}.rs"),
                    kind_label: "related file".into(),
                    bytes: Some(10),
                });
            }
            let rendered = render_pack(&pack);
            assert!(
                rendered.len() <= ceiling,
                "parts={parts} ceiling={ceiling} len={}",
                rendered.len()
            );
        }
    }
}

#[test]
fn pack_ceiling_cuts_with_marker_when_nothing_else_fits() {
    let mut pack = input(Vec::new());
    pack.pack_ceiling_bytes = 16384;
    pack.required = vec![MustReadKind::SpecFile];
    pack.fields = (0..5)
        .map(|i| (format!("big-{i}"), "z".repeat(20000)))
        .collect();
    pack.must_read
        .push(spec_part(&"s".repeat(5000), "/proj/spec.md"));
    let rendered = render_pack(&pack);
    assert_eq!(rendered.len(), 16384, "{rendered}");
    let uncapped = render_pack_uncapped(&pack);
    assert!(uncapped.contains(&"z".repeat(20000)));
    // Head (27 + 1 + 153 = 181) + 5 field lines of (7 + 20000 = 20007) + collapsed spec (27) + 6 newlines.
    let cut_total = 181 + 1 + 5 * 20007 + 4 + 1 + 27;
    assert!(
        rendered.ends_with(&format!("\n{CEILING_MARKER_PREFIX}{cut_total} bytes)")),
        "{rendered}"
    );
}

#[test]
fn rights_match_owner_table() {
    assert_eq!(rights_of("worker").workspace, "own writable worktree");
    assert_eq!(
        rights_of("reviewer").workspace,
        "one disposable copy wiped after verdict"
    );
    assert_eq!(rights_of("researcher").workspace, "none");
    assert_eq!(rights_of("dispatcher").workspace, "none");
    // The integrator needs its model to resolve conflicts: network on, while
    // its workspace stays none (read-only).
    assert_eq!(rights_of("integrator").workspace, "none");
    // The dispatcher's network follows the project policy like every other agent role.
    for role in [
        "worker",
        "engineer",
        "reviewer",
        "researcher",
        "integrator",
        "dispatcher",
    ] {
        assert_eq!(rights_of(role).network, "on");
    }
    for role in ["leader", "unknown", "Dispatcher", ""] {
        assert_eq!(rights_of(role).network, "off");
    }
    for role in ["worker", "reviewer", "researcher"] {
        assert_eq!(rights_of(role).fs, "host read-only");
    }
    // The dispatcher sees only its pack folder.
    assert_eq!(rights_of("dispatcher").fs, "own dispatch pack read-only");
}

#[test]
fn dead_ends_prints_after_head_before_fields_and_must_read() {
    let mut pack = input(vec![("field".into(), "value".into())]);
    pack.dead_ends = Some("Dead ends:\nstuck on gate".into());
    pack.must_read.push(spec_part("spec body", "/proj/spec.md"));
    let rendered = render_pack(&pack);
    let head = rendered.find("Context pack (role: worker)").unwrap();
    let dead = rendered.find("Dead ends:\nstuck on gate").unwrap();
    let field = rendered.find("field: value").unwrap();
    let spec = rendered.find("/proj/spec.md: spec body").unwrap();
    assert!(head < dead && dead < field && field < spec, "{rendered}");
}

#[test]
fn dead_ends_exempt_from_pack_ceiling() {
    let section = format!("Dead ends:\n{}", "e".repeat(4000));
    let mut tight = input(Vec::new());
    tight.pack_ceiling_bytes = 256;
    tight.dead_ends = Some(section.clone());
    tight
        .must_read
        .push(spec_part(&"s".repeat(5000), "/proj/spec.md"));
    let rendered = render_pack(&tight);
    assert!(rendered.contains(&section), "{rendered}");
    assert!(
        rendered.contains("spec: rest at /proj/spec.md"),
        "{rendered}"
    );
}

#[test]
fn dead_ends_survives_hard_cut_while_rest_fits_ceiling() {
    let section = format!("Dead ends:\n{}", "e".repeat(4000));
    let mut pack = input(vec![("big".into(), "z".repeat(20000))]);
    pack.pack_ceiling_bytes = 1024;
    pack.dead_ends = Some(section.clone());
    pack.required = vec![MustReadKind::SpecFile];
    pack.must_read
        .push(spec_part(&"s".repeat(5000), "/proj/spec.md"));
    let rendered = render_pack(&pack);
    assert!(rendered.contains(&section), "{rendered}");
    assert!(rendered.contains("pack truncated at ceiling"), "{rendered}");
    let rest_len = rendered.len() - section.len() - 1;
    assert!(rest_len <= 1024, "rest {rest_len}: {rendered}");
}

#[test]
fn no_dead_ends_keeps_clean_shape() {
    let pack = render_pack(&input(vec![("a".into(), "one".into())]));
    assert_eq!(
        pack,
        format!("Context pack (role: worker)\n{CONTENT_IS_DATA_RULE}\na: one")
    );
}

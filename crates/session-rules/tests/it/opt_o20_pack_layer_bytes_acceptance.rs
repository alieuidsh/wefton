//! ACCEPTANCE:
use wefton_session_rules::role_context::data_rule::CONTENT_IS_DATA_RULE;
use wefton_session_rules::role_context::layers::compute_pack_layers;
use wefton_session_rules::role_context::{
    IndexItem, MustRead, MustReadKind, PackInput, render_pack, rights_of,
};

fn base_input() -> PackInput {
    PackInput {
        role: "worker".into(),
        project_id: "p".into(),
        agent_id: "a".into(),
        rights: rights_of("worker"),
        fields: Vec::new(),
        dead_ends: None,
        must_read: vec![MustRead {
            kind: MustReadKind::SpecFile,
            label: "/proj/spec.md".into(),
            body: "small inline body".into(),
            rest: Some("/proj/spec.md".into()),
        }],
        required: vec![MustReadKind::SpecFile],
        index: vec![
            IndexItem {
                path: "/proj/a.rs".into(),
                kind_label: "related file".into(),
                bytes: None,
            },
            IndexItem {
                path: "/proj/b.rs".into(),
                kind_label: "related file".into(),
                bytes: None,
            },
            IndexItem {
                path: "/proj/ref-big.md".into(),
                kind_label: "related file".into(),
                bytes: Some(100_000),
            },
        ],
        inline_cap_chars: 8000,
        pack_ceiling_bytes: 49152,
    }
}

#[test]
fn opt_o20_pack_layer_bytes_acceptance() {
    let input = base_input();
    let pack = render_pack(&input);
    let layers = compute_pack_layers(&input, &pack);

    // (1) layer1 = the three index lines, layer2 = the inline body section only.
    let line_a = "/proj/a.rs - related file, size unknown";
    let line_b = "/proj/b.rs - related file, size unknown";
    let line_ref = "/proj/ref-big.md - related file, 100000 bytes";
    let expected_layer1 = (line_a.len() + line_b.len() + line_ref.len()) as u64;
    let section =
        "/proj/spec.md: small inline body\n... truncated: 17/17 chars; rest at /proj/spec.md";
    assert_eq!(layers.layer1_bytes, expected_layer1, "pack:\n{pack}");
    assert_eq!(layers.layer2_bytes, section.len() as u64, "pack:\n{pack}");
    assert_eq!(layers.layer3_inlined_bytes, 0);
    assert_eq!(layers.layer3_available_bytes, 100_000);
    // Framing bytes: head "Context pack (role: worker)" and the rule line + 2 section
    // separators ("\n" head|section, "\n" section|tail). Pack is
    // head \n section \n tail, tail = the three index lines joined by "\n"
    // (2 more separators, inside layer1+framing accounting below).
    // layer1 counts line contents only, so the 2 intra-tail separators are
    // framing too: framing = head + 2 + 2.
    let head = format!("Context pack (role: worker)\n{CONTENT_IS_DATA_RULE}");
    let expected_framing = (head.len() + 4) as u64;
    assert_eq!(layers.framing_bytes, expected_framing, "pack:\n{pack}");
    assert_eq!(
        layers.layer1_bytes + layers.layer2_bytes + layers.framing_bytes,
        pack.len() as u64,
        "pack:\n{pack}"
    );

    // (2) the 100 kB reference content is not in the pack; only its path is.
    let reference_content = "REFBODY-".repeat(12_500); // 100_000 bytes
    assert_eq!(reference_content.len(), 100_000);
    assert!(
        !pack.contains(&reference_content[..4096]),
        "reference body leaked into pack:\n{pack}"
    );
    assert!(pack.contains("/proj/ref-big.md"), "pack:\n{pack}");

    // (4) adding one index item raises layer1 by exactly that line and
    // changes layer2 by 0.
    let mut grown = base_input();
    grown.index.push(IndexItem {
        path: "/proj/c.rs".into(),
        kind_label: "related file".into(),
        bytes: None,
    });
    let grown_pack = render_pack(&grown);
    let grown_layers = compute_pack_layers(&grown, &grown_pack);
    let added_line = "/proj/c.rs - related file, size unknown";
    assert_eq!(
        grown_layers.layer1_bytes - layers.layer1_bytes,
        added_line.len() as u64,
        "pack:\n{grown_pack}"
    );
    assert_eq!(grown_layers.layer2_bytes, layers.layer2_bytes);
    assert_eq!(grown_layers.layer3_available_bytes, 100_000);
}

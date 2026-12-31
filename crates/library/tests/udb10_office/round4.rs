//! ACCEPTANCE:
use super::super::*;

#[test]
fn ods_residual_cells_after_full_repetition() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let xml = br#"<office:document-content><office:body><office:spreadsheet><table:table table:name="Cap">
    <table:table-row><table:table-cell table:number-columns-repeated="199995"/></table:table-row>
    <table:table-row table:number-rows-repeated="2"><table:table-cell><text:p>alpha</text:p></table:table-cell>
    <table:table-cell><text:p>beta</text:p></table:table-cell><table:table-cell><text:p>gamma</text:p></table:table-cell></table:table-row>
    </table:table></office:spreadsheet></office:body></office:document-content>"#;
    std::fs::write(root.join("cap.ods"), zip(&[("content.xml", xml, true)])).unwrap();
    setup_lib(&root, &data).index("off").unwrap();
    let rows = chunks_for(&data, "cap.ods");
    let text = &rows[0].2;
    assert_eq!(text.matches("alpha").count(), 2, "{text}");
    assert_eq!(text.matches("beta").count(), 2);
    assert_eq!(text.matches("gamma").count(), 1);
}

fn check_metadata(ppt: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let reg = setup_lib(&root, &data);
    let (file, main, rels, stem, first, second, body) = if ppt {
        (
            "keep.pptx",
            "ppt/presentation.xml",
            "ppt/_rels/presentation.xml.rels",
            "slides/slide",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="a"/>"#,
            r#"<p:sldId r:id="b"/></p:sldIdLst></p:presentation>"#,
            "<p:sld><a:p><a:r><a:t>Saved</a:t></a:r></a:p></p:sld>",
        )
    } else {
        (
            "keep.xlsx",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "worksheets/sheet",
            r#"<workbook><sheets><sheet name="One" r:id="a"/>"#,
            r#"<sheet name="Two" r:id="b"/></sheets></workbook>"#,
            r#"<worksheet><sheetData><row><c t="inlineStr"><is><t>Saved</t></is></c></row></sheetData></worksheet>"#,
        )
    };
    let dir = main.split('/').next().unwrap();
    let one = format!(r#"<Relationships><Relationship Id="a" Target="{stem}1.xml"/>"#);
    let all = format!(r#"{one}<Relationship Id="b" Target="{stem}2.xml"/></Relationships>"#);
    let full = format!("{first}{second}");
    let write = |meta: &str, links: &str| {
        std::fs::write(
            root.join(file),
            zip(&[
                (main, meta.as_bytes(), false),
                (rels, links.as_bytes(), false),
                (&format!("{dir}/{stem}1.xml"), body.as_bytes(), true),
                (&format!("{dir}/{stem}2.xml"), body.as_bytes(), true),
            ]),
        )
        .unwrap()
    };
    write(&full, &all);
    reg.index("off").unwrap();
    let saved = chunks_for(&data, file);
    assert_eq!(saved.len(), 2, "{saved:?}");
    for (meta, links) in [
        (first, &all),
        (&full, &one),
        (&full, &format!("{one}</Relationships>")),
        (&full, &all.replace("2.xml", "3.xml")),
    ] {
        write(meta, links);
        let result = reg.index("off").unwrap().json();
        assert_eq!(chunks_for(&data, file), saved, "{result}");
        assert_eq!(result["skipped"][0]["reason"], "office-corrupt", "{result}");
    }
}

#[test]
fn malformed_presentation_keeps_all_chunks() {
    check_metadata(true)
}
#[test]
fn malformed_workbook_keeps_all_chunks() {
    check_metadata(false)
}

#[test]
fn broken_style_or_notes_metadata_preserves_index() {
    for (name, main, body, metadata) in [
        (
            "keep.xlsx",
            "xl/worksheets/sheet1.xml",
            "<worksheet><sheetData><row><c><v>15</v></c></row></sheetData></worksheet>",
            "xl/styles.xml",
        ),
        (
            "keep.pptx",
            "ppt/slides/slide1.xml",
            "<p:sld><a:p><a:r><a:t>Saved</a:t></a:r></a:p></p:sld>",
            "ppt/slides/_rels/slide1.xml.rels",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        let data = tmp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let reg = setup_lib(&root, &data);
        std::fs::write(root.join(name), zip(&[(main, body.as_bytes(), true)])).unwrap();
        reg.index("off").unwrap();
        let saved = chunks_for(&data, name);
        assert_eq!(saved.len(), 1);
        std::fs::write(
            root.join(name),
            zip(&[
                (
                    main,
                    body.replace("15", "77")
                        .replace("Saved", "Changed")
                        .as_bytes(),
                    true,
                ),
                (metadata, b"<unclosed>", false),
            ]),
        )
        .unwrap();
        let result = reg.index("off").unwrap().json();
        assert_eq!(chunks_for(&data, name), saved, "{result}");
        assert_eq!(result["skipped"][0]["reason"], "office-corrupt");
    }
}

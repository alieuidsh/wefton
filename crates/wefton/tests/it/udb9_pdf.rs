#![allow(missing_docs)]
use rusqlite::Connection;
use std::path::Path;
use wefton_library::{AddRequest, Registry};

fn pdf(pages: &[&str]) -> Vec<u8> {
    pdf_inner(pages, false)
}
fn pdf_inner(pages: &[&str], cjk: bool) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    if cjk {
        objects[2] =
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 4 0 R >>".to_owned();
        let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /Adobe-Identity-UCS def /CMapType 2 def 1 begincodespacerange <00> <FF> endcodespacerange 2 beginbfchar <41> <4E2D> <42> <6587> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
        objects.push(format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            cmap.len(),
            cmap
        ));
    }
    let mut kids = Vec::new();
    for stream in pages {
        let page = objects.len() + 1;
        kids.push(format!("{page} 0 R"));
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", page + 1));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            stream.len(),
            stream
        ));
    }
    objects[1] = format!(
        "<< /Type /Pages /Count {} /Kids [{}] >>",
        pages.len(),
        kids.join(" ")
    );
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, object).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}
fn text(value: &str) -> String {
    format!("BT /F1 18 Tf 72 720 Td ({value}) Tj ET")
}
fn register_with_pdf_timeout(root: &Path, data: &Path, timeout: std::time::Duration) -> Registry {
    let registry = Registry::new(data.to_owned()).with_pdf_timeout(timeout);
    registry
        .add(AddRequest {
            root: root.to_owned(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry
}
fn register(root: &Path, data: &Path) -> Registry {
    let registry = Registry::new(data.to_owned());
    registry
        .add(AddRequest {
            root: root.to_owned(),
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry
}
fn rows(data: &Path) -> Vec<(i64, String, String, String)> {
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT id,heading_path,text,meta FROM chunks ORDER BY ord")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}
#[test]
fn library_find_page_numbers_survive_cross_references_and_the_candidate_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let mut pages = vec![text("Winter field notes"); 109];
    pages[0] = text("Foreword refers to PDF page 3");
    pages[1].clear();
    pages[2] = text("Daffodil field notes");
    pages[53] = text("Appendix on mangoes");
    pages[54] = text("Middle chapter on turnips");
    let streams: Vec<_> = pages.iter().map(String::as_str).collect();
    std::fs::write(root.join("book.pdf"), pdf(&streams)).unwrap();
    let run = |args: &[&str]| {
        let output = crate::harness::ext::wefton_command()
            .current_dir(tmp.path())
            .env("WEFTON_DATA_DIR", &data)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    run(&[
        "library", "add", "--id", "docs", "--root", "docs", "--scope", "global",
    ]);
    run(&[
        "library",
        "index",
        "docs",
        "--no-embed",
        "--max-model-turns",
        "0",
    ]);
    for (query, page, word) in [
        ("PDF page 3", "p.3", "Daffodil"),
        ("PDF 第3頁", "p.3", "Daffodil"),
        ("PDF page 54", "p.54", "mangoes"),
        ("PDF 第 54 頁", "p.54", "mangoes"),
        ("PDF第５４頁", "p.54", "mangoes"),
        ("PDF middle page", "p.55", "turnips"),
    ] {
        let answer = run(&["library", "find", query, "--limit", "1"]);
        let hit = &answer["results"][0];
        let heading = hit["heading_path"].as_str().unwrap_or_default();
        assert_eq!(heading.split(" > ").next(), Some(page), "{query}: {answer}");
        assert!(hit["snippet"].as_str().unwrap().contains(word), "{answer}");
    }
    for query in ["PDF page 2", "PDF 第 110 頁"] {
        let answer = run(&["library", "find", query]);
        assert_eq!(
            answer["results"],
            serde_json::json!([]),
            "{query}: {answer}"
        );
    }
    let topic = run(&["library", "find", "Foreword refers to PDF page 3"]);
    assert!(
        topic["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["snippet"].as_str().unwrap().contains("Foreword")),
        "{topic}"
    );
}

#[test]
fn pages_empty_incremental_and_delete() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let a = text("First heading");
    let b = text("Second heading");
    let c = text("Third heading");
    let image = "q 10 0 0 10 72 720 cm BI /W 1 /H 1 /BPC 8 /CS /RGB ID fff EI Q";
    std::fs::write(root.join("a.pdf"), pdf(&[&a, &b, &c, image])).unwrap();
    let registry = register(&root, &data);
    registry.index("test").unwrap();
    let before = rows(&data);
    assert_eq!(before.len(), 4, "{before:?}");
    for (i, row) in before.iter().enumerate() {
        assert!(row.1.starts_with(&format!("p.{}", i + 1)));
        let meta: serde_json::Value = serde_json::from_str(&row.3).unwrap();
        assert_eq!(meta["page"], i + 1);
    }
    let meta: serde_json::Value = serde_json::from_str(&before[3].3).unwrap();
    assert_eq!(meta["needs_tier2"], true);
    assert!(before[3].2.is_empty());
    let changed = text("Changed heading");
    std::fs::write(root.join("a.pdf"), pdf(&[&a, &changed, &c, image])).unwrap();
    registry.index("test").unwrap();
    let after = rows(&data);
    for i in [0, 2, 3] {
        assert_eq!(before[i].0, after[i].0);
    }
    assert_ne!(before[1].0, after[1].0);
    std::fs::remove_file(root.join("a.pdf")).unwrap();
    registry.index("test").unwrap();
    assert!(rows(&data).is_empty());
}
#[test]
fn malformed_pdf_does_not_stop_indexing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("bad.pdf"), b"%PDF-1.7\ninvalid").unwrap();
    std::fs::write(root.join("ok.txt"), "indexed").unwrap();
    let result = register(&root, &data).index("test").unwrap().json();
    assert!(!result["skipped"].as_array().unwrap().is_empty());
    assert_eq!(rows(&data).len(), 1);
}
#[test]
fn table_is_pipe_formatted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let mut stream = String::new();
    for row in 0..3 {
        for col in 0..3 {
            stream.push_str(&format!(
                "BT /F1 12 Tf {} {} Td (R{}C{}) Tj ET\n",
                72 + col * 100,
                720 - row * 24,
                row + 1,
                col + 1
            ));
        }
    }
    std::fs::write(root.join("table.pdf"), pdf(&[&stream])).unwrap();
    register(&root, &data).index("test").unwrap();
    let rows = rows(&data);
    let text = rows.iter().map(|r| r.2.as_str()).collect::<String>();
    assert!(text.contains('|'), "{text}");
}
const ENCRYPTED_PDF: &[u8] = &[
    37, 80, 68, 70, 45, 49, 46, 52, 10, 37, 128, 129, 130, 131, 10, 55, 32, 48, 32, 111, 98, 106,
    10, 60, 60, 47, 67, 70, 32, 60, 60, 47, 83, 116, 100, 67, 70, 32, 60, 60, 47, 65, 117, 116,
    104, 69, 118, 101, 110, 116, 32, 47, 68, 111, 99, 79, 112, 101, 110, 47, 67, 70, 77, 32, 47,
    65, 69, 83, 86, 51, 47, 76, 101, 110, 103, 116, 104, 32, 51, 50, 62, 62, 62, 62, 47, 70, 105,
    108, 116, 101, 114, 32, 47, 83, 116, 97, 110, 100, 97, 114, 100, 47, 76, 101, 110, 103, 116,
    104, 32, 50, 53, 54, 47, 79, 32, 60, 57, 56, 65, 68, 70, 51, 52, 51, 54, 66, 66, 56, 53, 68,
    53, 54, 69, 50, 52, 53, 49, 56, 68, 50, 49, 51, 52, 66, 65, 65, 66, 70, 48, 52, 48, 56, 56, 57,
    50, 65, 57, 55, 50, 52, 51, 67, 68, 55, 52, 65, 67, 48, 65, 67, 50, 54, 67, 70, 52, 56, 50, 68,
    54, 69, 53, 70, 50, 55, 54, 69, 56, 70, 49, 66, 68, 65, 67, 57, 69, 50, 48, 49, 50, 56, 48, 53,
    50, 69, 50, 51, 49, 51, 50, 49, 50, 65, 62, 47, 79, 69, 32, 60, 55, 66, 67, 70, 67, 52, 57, 65,
    70, 69, 68, 48, 51, 48, 69, 55, 53, 51, 69, 49, 49, 50, 70, 48, 57, 68, 66, 50, 57, 57, 65, 49,
    53, 48, 68, 65, 53, 51, 66, 51, 56, 53, 69, 55, 51, 69, 48, 55, 51, 66, 55, 65, 48, 67, 52, 48,
    51, 67, 51, 70, 55, 56, 68, 56, 62, 47, 80, 32, 45, 52, 47, 82, 32, 54, 47, 83, 116, 109, 70,
    32, 47, 83, 116, 100, 67, 70, 47, 83, 116, 114, 70, 32, 47, 83, 116, 100, 67, 70, 47, 85, 32,
    60, 69, 65, 68, 51, 70, 50, 56, 53, 65, 70, 49, 48, 67, 70, 70, 55, 67, 55, 65, 51, 66, 70, 54,
    65, 51, 53, 65, 57, 66, 70, 56, 55, 53, 65, 53, 55, 50, 66, 52, 55, 54, 50, 48, 53, 70, 52, 51,
    56, 70, 51, 57, 48, 57, 48, 50, 48, 48, 53, 68, 54, 55, 68, 52, 55, 52, 50, 67, 56, 54, 48, 67,
    54, 51, 53, 65, 49, 53, 56, 50, 66, 53, 56, 48, 53, 53, 52, 70, 49, 66, 55, 67, 68, 67, 69, 66,
    48, 62, 47, 85, 69, 32, 60, 52, 55, 70, 57, 68, 68, 70, 68, 52, 53, 54, 48, 50, 49, 52, 53, 54,
    56, 48, 67, 54, 65, 57, 52, 67, 69, 69, 56, 49, 55, 51, 69, 51, 70, 55, 51, 50, 56, 57, 54, 56,
    66, 57, 57, 54, 51, 65, 57, 54, 57, 69, 65, 66, 52, 66, 52, 50, 48, 67, 55, 55, 53, 52, 56, 62,
    47, 86, 32, 53, 62, 62, 10, 101, 110, 100, 111, 98, 106, 10, 49, 32, 48, 32, 111, 98, 106, 10,
    60, 60, 47, 80, 97, 103, 101, 115, 32, 50, 32, 48, 32, 82, 47, 84, 121, 112, 101, 32, 47, 67,
    97, 116, 97, 108, 111, 103, 62, 62, 10, 101, 110, 100, 111, 98, 106, 10, 50, 32, 48, 32, 111,
    98, 106, 10, 60, 60, 47, 67, 111, 117, 110, 116, 32, 49, 47, 75, 105, 100, 115, 32, 91, 52, 32,
    48, 32, 82, 93, 47, 84, 121, 112, 101, 32, 47, 80, 97, 103, 101, 115, 62, 62, 10, 101, 110,
    100, 111, 98, 106, 10, 52, 32, 48, 32, 111, 98, 106, 10, 60, 60, 47, 67, 111, 110, 116, 101,
    110, 116, 115, 32, 53, 32, 48, 32, 82, 47, 77, 101, 100, 105, 97, 66, 111, 120, 32, 91, 48, 32,
    48, 32, 54, 49, 50, 32, 55, 57, 50, 93, 47, 80, 97, 114, 101, 110, 116, 32, 50, 32, 48, 32, 82,
    47, 82, 101, 115, 111, 117, 114, 99, 101, 115, 32, 60, 60, 47, 70, 111, 110, 116, 32, 60, 60,
    47, 70, 49, 32, 51, 32, 48, 32, 82, 62, 62, 62, 62, 47, 84, 121, 112, 101, 32, 47, 80, 97, 103,
    101, 62, 62, 10, 101, 110, 100, 111, 98, 106, 10, 53, 32, 48, 32, 111, 98, 106, 10, 60, 60, 47,
    76, 101, 110, 103, 116, 104, 32, 54, 52, 62, 62, 10, 115, 116, 114, 101, 97, 109, 10, 178, 123,
    194, 93, 115, 61, 249, 22, 22, 66, 30, 186, 131, 42, 238, 45, 56, 62, 86, 168, 29, 122, 98, 60,
    147, 202, 249, 111, 220, 72, 96, 66, 186, 55, 239, 176, 109, 187, 53, 66, 117, 123, 144, 140,
    150, 132, 3, 102, 192, 165, 165, 83, 199, 151, 230, 212, 170, 113, 34, 170, 149, 249, 127, 13,
    10, 101, 110, 100, 115, 116, 114, 101, 97, 109, 10, 101, 110, 100, 111, 98, 106, 10, 51, 32,
    48, 32, 111, 98, 106, 10, 60, 60, 47, 66, 97, 115, 101, 70, 111, 110, 116, 32, 47, 72, 101,
    108, 118, 101, 116, 105, 99, 97, 47, 83, 117, 98, 116, 121, 112, 101, 32, 47, 84, 121, 112,
    101, 49, 47, 84, 121, 112, 101, 32, 47, 70, 111, 110, 116, 62, 62, 10, 101, 110, 100, 111, 98,
    106, 10, 120, 114, 101, 102, 10, 48, 32, 56, 10, 48, 48, 48, 48, 48, 54, 53, 53, 51, 53, 32,
    54, 53, 53, 51, 53, 32, 102, 32, 10, 48, 48, 48, 48, 48, 48, 48, 53, 48, 49, 32, 48, 48, 48,
    48, 48, 32, 110, 32, 10, 48, 48, 48, 48, 48, 48, 48, 53, 52, 55, 32, 48, 48, 48, 48, 48, 32,
    110, 32, 10, 48, 48, 48, 48, 48, 48, 48, 56, 50, 56, 32, 48, 48, 48, 48, 48, 32, 110, 32, 10,
    48, 48, 48, 48, 48, 48, 48, 54, 48, 48, 32, 48, 48, 48, 48, 48, 32, 110, 32, 10, 48, 48, 48,
    48, 48, 48, 48, 55, 49, 54, 32, 48, 48, 48, 48, 48, 32, 110, 32, 10, 48, 48, 48, 48, 48, 48,
    48, 48, 48, 48, 32, 54, 53, 53, 51, 53, 32, 102, 32, 10, 48, 48, 48, 48, 48, 48, 48, 48, 49,
    53, 32, 48, 48, 48, 48, 48, 32, 110, 32, 10, 116, 114, 97, 105, 108, 101, 114, 10, 60, 60, 10,
    32, 32, 47, 83, 105, 122, 101, 32, 56, 10, 32, 32, 47, 82, 111, 111, 116, 32, 49, 32, 48, 32,
    82, 10, 32, 32, 47, 69, 110, 99, 114, 121, 112, 116, 32, 55, 32, 48, 32, 82, 10, 32, 32, 47,
    73, 68, 32, 91, 60, 69, 70, 49, 53, 55, 56, 68, 53, 50, 57, 66, 56, 55, 67, 65, 57, 67, 54, 69,
    55, 48, 57, 67, 53, 67, 69, 65, 68, 55, 50, 68, 69, 62, 32, 60, 69, 70, 49, 53, 55, 56, 68, 53,
    50, 57, 66, 56, 55, 67, 65, 57, 67, 54, 69, 55, 48, 57, 67, 53, 67, 69, 65, 68, 55, 50, 68, 69,
    62, 93, 10, 62, 62, 10, 115, 116, 97, 114, 116, 120, 114, 101, 102, 10, 56, 57, 52, 10, 37, 37,
    69, 79, 70, 10,
];
#[test]
fn encrypted_pdf_is_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("encrypted.pdf"), ENCRYPTED_PDF).unwrap();
    let result = register(&root, &data).index("test").unwrap().json();
    assert_eq!(result["skipped"][0]["reason"], "encrypted");
    assert!(rows(&data).is_empty());
}

#[test]
fn cjk_text_is_extracted_with_token_cap() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let content = format!("BT /F1 18 Tf 72 720 Td <{}> Tj ET", "4142".repeat(700));
    std::fs::write(root.join("cjk.pdf"), pdf_inner(&[&content], true)).unwrap();
    register(&root, &data).index("test").unwrap();
    let chunks = rows(&data);
    assert!(chunks.iter().any(|r| r.2.contains("中文")), "{chunks:?}");
    assert!(chunks.len() > 1, "{chunks:?}");
    assert!(
        chunks
            .iter()
            .all(|r| wefton_foundation::token_estimate::est_tokens(&r.2) <= 1024)
    );
}

#[test]
fn crafted_large_page_tree_times_out_without_blocking_other_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let count = 100_000;
    let kids = "3 0 R ".repeat(count);
    let stream = text(&"Document content ".repeat(100));
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>"),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut document = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(document.len());
        document.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = document.len();
    document.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        document.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    document.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    std::fs::write(root.join("slow.pdf"), document).unwrap();
    std::fs::write(root.join("other.txt"), "other indexed").unwrap();
    let report = register_with_pdf_timeout(&root, &data, std::time::Duration::from_millis(400))
        .index("test")
        .unwrap()
        .json();
    assert!(
        report["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("timeout:page>="))),
        "{report}"
    );
    assert!(rows(&data).iter().any(|row| row.2 == "other indexed"));
}

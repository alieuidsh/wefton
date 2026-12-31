//! ACCEPTANCE:
#![allow(missing_docs)]
use rusqlite::Connection;
use std::io::Write as _;
use std::path::Path;
use wefton::library_command::keyword_backend;
use wefton_library::keyword::KeywordBackend;
use wefton_library::{AddRequest, Registry};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}

/// Minimal ZIP writer for fixtures: (name, data, deflate, flags).
fn zip(entries: &[(&str, &[u8], bool, u16)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data, deflate, flags) in entries {
        let compressed: Vec<u8> = if *deflate {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            enc.write_all(data).unwrap();
            enc.finish().unwrap()
        } else {
            data.to_vec()
        };
        let method: u16 = if *deflate { 8 } else { 0 };
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc32(data).to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&compressed);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc32(data).to_le_bytes());
        central.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn docx_bytes(phrase: &str) -> Vec<u8> {
    let xml = format!(
        "<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{phrase}</w:t></w:r></w:p></w:body></w:document>"
    );
    zip(&[("word/document.xml", xml.as_bytes(), true, 0)])
}

fn xlsx_bytes(phrase: &str, flags: u16) -> Vec<u8> {
    let shared = format!(
        "<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><si><t>{phrase}</t></si></sst>"
    );
    let wb = "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets><sheet name=\"Data\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>";
    let rels = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>";
    let sheet = "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData><row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c></row></sheetData></worksheet>";
    zip(&[
        ("xl/sharedStrings.xml", shared.as_bytes(), true, flags),
        ("xl/workbook.xml", wb.as_bytes(), false, flags),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes(), false, 0),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes(), true, 0),
    ])
}

fn pptx_bytes(phrase: &str) -> Vec<u8> {
    let xml = format!(
        "<p:sld xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><p:cSld><p:sp><p:txBody><a:p><a:r><a:t>{phrase}</a:t></a:r></a:p></p:txBody></p:sp></p:cSld></p:sld>"
    );
    zip(&[("ppt/slides/slide1.xml", xml.as_bytes(), true, 0)])
}

fn odf_bytes(phrase: &str, kind: &str) -> Vec<u8> {
    let content = if kind == "ods" {
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"><office:body><office:spreadsheet><table:table table:name=\"SheetA\"><table:table-row><table:table-cell><text:p>{phrase}</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"
        )
    } else if kind == "odp" {
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"><office:body><office:presentation><draw:page draw:name=\"Slide1\"><draw:frame><draw:text-box><text:p>{phrase}</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document-content>"
        )
    } else {
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"><office:text><text:h>Title</text:h><text:p>{phrase}</text:p></office:text></office:document-content>"
        )
    };
    zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
            false,
            0,
        ),
        ("content.xml", content.as_bytes(), true, 0),
    ])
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

fn chunk_texts(data: &Path) -> Vec<String> {
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT text FROM chunks ORDER BY path, ord")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn search(data: &Path, query: &str) -> Vec<(String, String)> {
    let conn = Connection::open(data.join("libraries/test/library.db")).unwrap();
    keyword_backend().sync(&writer(&conn)).unwrap();
    keyword_backend()
        .search(&conn, query, 10)
        .unwrap()
        .iter()
        .map(|hit| (hit.path.clone(), hit.snippet.clone()))
        .collect()
}

#[test]
fn six_office_formats_index_and_search_by_phrase() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.docx"), docx_bytes("amberlantern quill")).unwrap();
    std::fs::write(root.join("b.xlsx"), xlsx_bytes("birchmeadow falcon", 0)).unwrap();
    std::fs::write(root.join("c.pptx"), pptx_bytes("cobaltprize magnet")).unwrap();
    std::fs::write(root.join("d.odt"), odf_bytes("deltagarden mosaic", "odt")).unwrap();
    std::fs::write(root.join("e.ods"), odf_bytes("embervelvet compass", "ods")).unwrap();
    std::fs::write(root.join("f.odp"), odf_bytes("frostwillow telegram", "odp")).unwrap();
    let result = register(&root, &data).index("test").unwrap().json();
    assert_eq!(result["skipped"], serde_json::json!([]), "{result}");
    for (file, token) in [
        ("a.docx", "amberlantern"),
        ("b.xlsx", "birchmeadow"),
        ("c.pptx", "cobaltprize"),
        ("d.odt", "deltagarden"),
        ("e.ods", "embervelvet"),
        ("f.odp", "frostwillow"),
    ] {
        let hits = search(&data, token);
        assert!(
            hits.iter()
                .any(|(path, snippet)| path == file && snippet.contains(token)),
            "{file} token {token} hits {hits:?}"
        );
    }
}

#[test]
fn corrupt_and_encrypted_office_files_skip_with_reason_and_indexing_continues() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("bad.docx"), b"not a zip archive").unwrap();
    std::fs::write(root.join("locked.xlsx"), xlsx_bytes("secretword hidden", 1)).unwrap();
    std::fs::write(
        root.join("good.odt"),
        odf_bytes("survivingword phrase", "odt"),
    )
    .unwrap();
    std::fs::write(root.join("note.txt"), "plain surviving text").unwrap();
    let result = register(&root, &data).index("test").unwrap().json();
    let skipped = result["skipped"].as_array().unwrap().clone();
    let reason_for = |path: &str| {
        skipped
            .iter()
            .find(|entry| entry["path"] == path)
            .unwrap_or_else(|| panic!("no skipped entry for {path}: {skipped:?}"))
            .clone()
    };
    let bad = reason_for("bad.docx");
    assert_eq!(bad["reason"], "office-corrupt", "{bad}");
    assert!(bad["reason_en"].as_str().unwrap().contains("skipped"));
    assert!(
        bad["reason_zh_tw"].as_str().unwrap().contains("跳過"),
        "{bad}"
    );
    let locked = reason_for("locked.xlsx");
    assert_eq!(locked["reason"], "office-encrypted", "{locked}");
    assert!(locked["reason_en"].as_str().unwrap().contains("skipped"));
    assert!(
        locked["reason_zh_tw"].as_str().unwrap().contains("跳過"),
        "{locked}"
    );
    let hits = search(&data, "survivingword");
    assert!(hits.iter().any(|(path, _)| path == "good.odt"), "{hits:?}");
    assert!(
        chunk_texts(&data)
            .iter()
            .any(|t| t.contains("plain surviving text"))
    );
}

#[test]
fn zip_bomb_style_docx_is_stopped_by_the_size_bound() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let filler = "a".repeat(17 * 1024 * 1024);
    let xml = format!(
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{filler}</w:t></w:r></w:p></w:body></w:document>"
    );
    std::fs::write(
        root.join("bomb.docx"),
        zip(&[("word/document.xml", xml.as_bytes(), true, 0)]),
    )
    .unwrap();
    std::fs::write(root.join("note.txt"), "after bomb text").unwrap();
    let result = register(&root, &data).index("test").unwrap().json();
    let skipped = result["skipped"].as_array().unwrap();
    assert!(
        skipped
            .iter()
            .any(|entry| { entry["path"] == "bomb.docx" && entry["reason"] == "office-too-large" }),
        "{result}"
    );
    assert!(
        chunk_texts(&data)
            .iter()
            .any(|t| t.contains("after bomb text"))
    );
}

#[test]
fn office_extraction_respects_the_time_bound() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("slow.docx"), docx_bytes("timedword phrase")).unwrap();
    std::fs::write(root.join("note.txt"), "still indexed text").unwrap();
    let registry = Registry::new(data.clone()).with_pdf_timeout(std::time::Duration::ZERO);
    registry
        .add(AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let result = registry.index("test").unwrap().json();
    let skipped = result["skipped"].as_array().unwrap();
    assert!(
        skipped
            .iter()
            .any(|entry| { entry["path"] == "slow.docx" && entry["reason"] == "office-timeout" }),
        "{result}"
    );
    assert!(
        chunk_texts(&data)
            .iter()
            .any(|t| t.contains("still indexed text"))
    );
}

fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
    let path = std::path::Path::new(conn.path().unwrap());
    assert_eq!(path.file_name().unwrap(), "library.db");
    wefton_storage::st_store::open_library_db_write(
        path.parent().unwrap(),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap()
}

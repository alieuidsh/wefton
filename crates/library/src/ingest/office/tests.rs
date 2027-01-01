use super::*;
use std::io::Write as _;

fn crc(bytes: &[u8]) -> u32 {
    crc32(bytes)
}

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
        out.extend_from_slice(&crc(data).to_le_bytes());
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
        central.extend_from_slice(&crc(data).to_le_bytes());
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

fn deadline() -> Instant {
    Instant::now() + std::time::Duration::from_secs(60)
}

#[test]
fn docx_deflated_paragraphs() {
    let xml = b"<?xml version=\"1.0\"?><w:document xmlns:w=\"x\"><w:body><w:p><w:r><w:t>amber lantern</w:t></w:r></w:p><w:p><w:r><w:t>second &amp; line</w:t></w:r></w:p></w:body></w:document>";
    let bytes = zip(&[("word/document.xml", xml, true, 0)]);
    let sections = extract(&bytes, Format::Docx, deadline()).unwrap();
    let text: String = sections
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("amber lantern"), "{text}");
    assert!(text.contains("second & line"), "{text}");
}

#[test]
fn encrypted_entry_is_refused() {
    let xml = b"<w:document/>";
    let bytes = zip(&[("word/document.xml", xml, false, 1)]);
    assert_eq!(
        extract(&bytes, Format::Docx, deadline()).err(),
        Some(CODE_ENCRYPTED)
    );
}

#[test]
fn corrupt_archive_is_refused() {
    assert_eq!(
        extract(b"not a zip at all", Format::Docx, deadline()).err(),
        Some(CODE_CORRUPT)
    );
}

#[test]
fn oversized_entry_is_refused_before_inflate() {
    let big = vec![b'a'; MAX_ENTRY_BYTES + 1];
    let xml = {
        let mut v = b"<w:document><w:body><w:p><w:r><w:t>".to_vec();
        v.extend_from_slice(&big);
        v.extend_from_slice(b"</w:t></w:r></w:p></w:body></w:document>");
        v
    };
    let bytes = zip(&[("word/document.xml", &xml, true, 0)]);
    assert_eq!(
        extract(&bytes, Format::Docx, deadline()).err(),
        Some(CODE_TOO_LARGE)
    );
}

#[test]
fn word_table_separators_stay_between_their_runs() {
    let xml = b"<w:document><w:body><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Quartz</w:t><w:tab/><w:t>Lantern</w:t><w:br/><w:t>120</w:t><w:cr/><w:t>75</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>";
    let bytes = zip(&[("word/document.xml", xml, true, 0)]);
    let sections = extract(&bytes, Format::Docx, deadline()).unwrap();
    assert_eq!(
        sections[0].text.lines().next(),
        Some("| Quartz Lantern 120 75 |")
    );
}

#[test]
fn odf_cell_and_slide_preserve_word_boundaries() {
    let words = "<text:p>Peacock<text:s/>Mountain</text:p><text:p>Lake</text:p>";
    let ods = format!(
        "<office:spreadsheet><table:table><table:table-row><table:table-cell>{words}</table:table-cell></table:table-row></table:table></office:spreadsheet>"
    );
    let odp = format!("<office:presentation><draw:page>{words}</draw:page></office:presentation>");
    for (format, xml, expected) in [
        (Format::Ods, ods, "| Peacock Mountain Lake |"),
        (Format::Odp, odp, "Peacock Mountain\nLake"),
    ] {
        let bytes = zip(&[("content.xml", xml.as_bytes(), true, 0)]);
        let sections = extract(&bytes, format, deadline()).unwrap();
        assert!(sections[0].text.contains(expected), "{}", sections[0].text);
    }
}

#[test]
fn xlsx_inline_and_shared_strings_omit_phonetic_guides() {
    let rich = r#"<r><t>漢</t></r><r><t>字</t></r><rPh sb="0" eb="2"><t>カンジ</t></rPh>"#;
    let shared = format!("<sst><si>{rich}</si></sst>");
    let sheet = format!(
        r#"<worksheet><sheetData><row><c t="inlineStr"><is>{rich}</is></c><c t="s"><v>0</v></c></row></sheetData></worksheet>"#
    );
    let bytes = zip(&[
        ("xl/sharedStrings.xml", shared.as_bytes(), true, 0),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes(), true, 0),
    ]);
    let sections = extract(&bytes, Format::Xlsx, deadline()).unwrap();
    assert!(
        sections[0].text.contains("| 漢字 | 漢字 |"),
        "{}",
        sections[0].text
    );
}

#[test]
fn xlsx_elapsed_hours_do_not_wrap_like_a_clock() {
    let styles = br#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="[h]:mm"/><numFmt numFmtId="165" formatCode="[m]:ss"/><numFmt numFmtId="166" formatCode="[s]"/></numFmts><cellXfs><xf numFmtId="46"/><xf numFmtId="164"/><xf numFmtId="21"/><xf numFmtId="165"/><xf numFmtId="166"/></cellXfs></styleSheet>"#;
    let sheet = br#"<worksheet><sheetData><row><c s="0"><v>1.5</v></c><c s="1"><v>1.5</v></c><c s="2"><v>1.5</v></c><c s="3"><v>1.5</v></c><c s="4"><v>1.5</v></c></row></sheetData></worksheet>"#;
    let bytes = zip(&[
        ("xl/styles.xml", styles, true, 0),
        ("xl/worksheets/sheet1.xml", sheet, true, 0),
    ]);
    let sections = extract(&bytes, Format::Xlsx, deadline()).unwrap();
    assert!(
        sections[0]
            .text
            .contains("| 36:00:00 | 36:00 | 12:00:00 | 2160:00 | 129600 |"),
        "{}",
        sections[0].text
    );
}

#[test]
fn xlsx_shared_strings_and_inline() {
    let shared = b"<sst><si><t>sharedword</t></si></sst>";
    let sheet = b"<worksheet><sheetData><row><c t=\"s\"><v>0</v></c><c t=\"inlineStr\"><is><t>inlineword</t></is></c><c><v>42</v></c></row></sheetData></worksheet>";
    let wb = b"<workbook><sheets><sheet name=\"Data\" r:id=\"rId1\"/></sheets></workbook>";
    let rels = b"<Relationships><Relationship Id=\"rId1\" Target=\"worksheets/sheet1.xml\"/></Relationships>";
    let bytes = zip(&[
        ("xl/sharedStrings.xml", shared, false, 0),
        ("xl/workbook.xml", wb, false, 0),
        ("xl/_rels/workbook.xml.rels", rels, false, 0),
        ("xl/worksheets/sheet1.xml", sheet, true, 0),
    ]);
    let sections = extract(&bytes, Format::Xlsx, deadline()).unwrap();
    assert_eq!(sections[0].heading, "Data");
    assert!(
        sections[0].text.contains("sharedword"),
        "{}",
        sections[0].text
    );
    assert!(sections[0].text.contains("inlineword"));
    assert!(sections[0].text.contains("42"));
}

#[test]
fn odt_paragraphs_and_ods_cells() {
    let odt = zip(&[(
        "content.xml",
        b"<office:document-content><office:text><text:h>Head</text:h><text:p>bodyword</text:p></office:text></office:document-content>",
        true,
        0,
    )]);
    let sections = extract(&odt, Format::Odt, deadline()).unwrap();
    assert!(
        sections[0].text.contains("bodyword"),
        "{}",
        sections[0].text
    );
    let ods = zip(&[(
        "content.xml",
        b"<office:document-content><office:body><office:spreadsheet><table:table table:name=\"SheetA\"><table:table-row><table:table-cell><text:p>cellword</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>",
        false,
        0,
    )]);
    let sections = extract(&ods, Format::Ods, deadline()).unwrap();
    assert_eq!(sections[0].heading, "SheetA");
    assert!(sections[0].text.contains("cellword"));
}

#[test]
fn reason_messages_are_bilingual() {
    for code in [
        CODE_CORRUPT,
        CODE_ENCRYPTED,
        CODE_TOO_LARGE,
        CODE_TIMEOUT,
        CODE_UNSUPPORTED,
        CODE_CAP_CELLS,
        CODE_CAP_SIZE,
    ] {
        let (en, zh) = reason_messages(code);
        assert!(en.contains("skipped") || en.contains("cap"), "{code}: {en}");
        assert!(zh.contains("跳過") || zh.contains("上限"), "{code}: {zh}");
    }
}

#[test]
fn ods_64x64x52k_bomb_caps_with_prefix_and_bounded_memory() {
    let big_cell = "Z".repeat(52_000);
    let ods_bomb = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Bomb"><table:table-row table:number-rows-repeated="64"><table:table-cell table:number-columns-repeated="64"><text:p>{big_cell}</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
    );
    let bytes = zip(&[("content.xml", ods_bomb.as_bytes(), true, 0)]);
    let t0 = Instant::now();
    let outcome = extract_with_outcome(&bytes, Format::Ods, deadline()).unwrap();
    let elapsed = t0.elapsed();
    assert_eq!(outcome.cap_reason, Some(CODE_CAP_SIZE));
    assert!(!outcome.sections.is_empty(), "must retain allowed prefix");
    assert!(outcome.sections[0].text.len() <= MAX_TEXT_BYTES + 64);
    eprintln!("bomb extraction took {elapsed:?}");
}

#[test]
fn odf_over_64mb_uncompressed_streams_prefix_and_reports_cap_size() {
    let pad = "a".repeat(1024 * 1024);
    let mut xml =
        String::from("<office:document-content><office:text><text:p>HeadPrefix</text:p><!--");
    for _ in 0..66 {
        xml.push_str(&pad);
    }
    xml.push_str("--></office:text></office:document-content>");
    let bytes = zip(&[("content.xml", xml.as_bytes(), true, 0)]);
    assert!(
        bytes.len() < 2 * 1024 * 1024,
        "zip should compress tightly: {}",
        bytes.len()
    );
    let outcome = extract_with_outcome(&bytes, Format::Odt, deadline()).unwrap();
    assert_eq!(outcome.cap_reason, Some(CODE_CAP_SIZE));
    assert!(
        outcome
            .sections
            .iter()
            .any(|s| s.text.contains("HeadPrefix")),
        "must retain prefix before 64 MiB cap"
    );
}

#[test]
fn scan_xml_rejects_unclosed_and_mismatched_tags() {
    assert_eq!(
        scan_xml("<root><a>text", deadline(), &mut |_| Ok(())),
        Err(CODE_CORRUPT)
    );
    assert_eq!(
        scan_xml("<root><a></b></root>", deadline(), &mut |_| Ok(())),
        Err(CODE_CORRUPT)
    );
    assert_eq!(
        scan_xml("<root><a/></root>", deadline(), &mut |_| Ok(())),
        Ok(())
    );
}

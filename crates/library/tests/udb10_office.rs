//! ACCEPTANCE:
use rusqlite::Connection;
use std::path::Path;
use wefton_library::{AddRequest, Registry};

mod udb10_office {
    pub(super) mod archive;
    mod round4;
}
use udb10_office::archive::zip;

fn cfb_v3(streams: &[(&str, &[u8])]) -> Vec<u8> {
    const SEC: usize = 512;
    const FREE: u32 = 0xFFFF_FFFF;
    const END: u32 = 0xFFFF_FFFE;
    const FATSECT: u32 = 0xFFFF_FFFD;

    let mut stream_sectors: Vec<Vec<u8>> = Vec::new();
    let mut stream_meta: Vec<(u32, usize)> = Vec::new();
    for (_, data) in streams {
        let padded_len = data.len().max(4096).div_ceil(SEC) * SEC;
        let start = (2 + stream_sectors.len()) as u32;
        for chunk_idx in 0..(padded_len / SEC) {
            let mut sec = vec![0u8; SEC];
            let s = chunk_idx * SEC;
            if s < data.len() {
                let e = (s + SEC).min(data.len());
                sec[..e - s].copy_from_slice(&data[s..e]);
            }
            stream_sectors.push(sec);
        }
        stream_meta.push((start, data.len()));
    }

    let mut fat = vec![FREE; 128];
    fat[0] = FATSECT;
    fat[1] = END;
    for &(start, size) in &stream_meta {
        let count = size.max(4096).div_ceil(SEC);
        for i in 0..count {
            let idx = start as usize + i;
            fat[idx] = if i + 1 == count {
                END
            } else {
                (idx + 1) as u32
            };
        }
    }

    let mut dir = vec![0u8; SEC];
    let write_entry = |buf: &mut [u8],
                       slot: usize,
                       name: &str,
                       obj_type: u8,
                       child: u32,
                       left: u32,
                       right: u32,
                       start: u32,
                       size: u32| {
        let off = slot * 128;
        let utf16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        for (i, ch) in utf16.iter().enumerate() {
            buf[off + i * 2..off + i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
        }
        buf[off + 64..off + 66].copy_from_slice(&((utf16.len() * 2) as u16).to_le_bytes());
        buf[off + 66] = obj_type;
        buf[off + 67] = 1;
        buf[off + 68..off + 72].copy_from_slice(&left.to_le_bytes());
        buf[off + 72..off + 76].copy_from_slice(&right.to_le_bytes());
        buf[off + 76..off + 80].copy_from_slice(&child.to_le_bytes());
        buf[off + 116..off + 120].copy_from_slice(&start.to_le_bytes());
        buf[off + 120..off + 124].copy_from_slice(&size.to_le_bytes());
    };
    let root_child = if streams.is_empty() { FREE } else { 1 };
    write_entry(&mut dir, 0, "Root Entry", 5, root_child, FREE, FREE, END, 0);
    for (idx, (name, _)) in streams.iter().enumerate() {
        let right = if idx + 1 < streams.len() {
            (idx + 2) as u32
        } else {
            FREE
        };
        let (start, size) = stream_meta[idx];
        write_entry(
            &mut dir,
            idx + 1,
            name,
            2,
            FREE,
            FREE,
            right,
            start,
            size as u32,
        );
    }

    let mut hdr = vec![0u8; SEC];
    hdr[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    hdr[24..26].copy_from_slice(&0x003Eu16.to_le_bytes());
    hdr[26..28].copy_from_slice(&3u16.to_le_bytes());
    hdr[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
    hdr[30..32].copy_from_slice(&9u16.to_le_bytes());
    hdr[32..34].copy_from_slice(&6u16.to_le_bytes());
    hdr[44..48].copy_from_slice(&1u32.to_le_bytes());
    hdr[48..52].copy_from_slice(&1u32.to_le_bytes());
    hdr[56..60].copy_from_slice(&4096u32.to_le_bytes());
    hdr[60..64].copy_from_slice(&END.to_le_bytes());
    hdr[68..72].copy_from_slice(&END.to_le_bytes());
    hdr[76..80].copy_from_slice(&0u32.to_le_bytes());
    for i in 1..109 {
        hdr[76 + i * 4..80 + i * 4].copy_from_slice(&FREE.to_le_bytes());
    }

    let mut out = Vec::with_capacity((2 + stream_sectors.len()) * SEC + SEC);
    out.extend_from_slice(&hdr);
    for entry in fat {
        out.extend_from_slice(&entry.to_le_bytes());
    }
    out.extend_from_slice(&dir);
    for sec in stream_sectors {
        out.extend_from_slice(&sec);
    }
    out
}

fn build_valid_doc(text: &str) -> Vec<u8> {
    let body = format!("{text}\r");
    let n = body.len() as u32;
    let mut word = vec![0u8; 0x400 + body.len()];
    word[0..2].copy_from_slice(&0xA5ECu16.to_le_bytes());
    word[2..4].copy_from_slice(&0x00C1u16.to_le_bytes());
    word[0x0A..0x0C].copy_from_slice(&(1u16 << 9).to_le_bytes());
    word[0x4C..0x50].copy_from_slice(&n.to_le_bytes());
    let mut clx = Vec::new();
    clx.push(0x02);
    clx.extend_from_slice(&(16u32).to_le_bytes());
    clx.extend_from_slice(&0u32.to_le_bytes());
    clx.extend_from_slice(&n.to_le_bytes());
    clx.extend_from_slice(&0u16.to_le_bytes());
    let fc: u32 = ((0x400u32) * 2) | 0x4000_0000;
    clx.extend_from_slice(&fc.to_le_bytes());
    clx.extend_from_slice(&0u16.to_le_bytes());
    word[0x01A2..0x01A6].copy_from_slice(&0u32.to_le_bytes());
    word[0x01A6..0x01AA].copy_from_slice(&(clx.len() as u32).to_le_bytes());
    word[0x400..0x400 + body.len()].copy_from_slice(body.as_bytes());
    cfb_v3(&[("WordDocument", &word), ("1Table", &clx)])
}

fn build_valid_xls(text: &str) -> Vec<u8> {
    let rec = |id: u16, body: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(4 + body.len());
        v.extend_from_slice(&id.to_le_bytes());
        v.extend_from_slice(&(body.len() as u16).to_le_bytes());
        v.extend_from_slice(body);
        v
    };
    let mut bof_global = vec![0u8; 16];
    bof_global[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    bof_global[2..4].copy_from_slice(&0x0005u16.to_le_bytes());
    let mut bof_sheet = vec![0u8; 16];
    bof_sheet[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    bof_sheet[2..4].copy_from_slice(&0x0010u16.to_le_bytes());
    let mut label = Vec::new();
    label.extend_from_slice(&0u16.to_le_bytes());
    label.extend_from_slice(&0u16.to_le_bytes());
    label.extend_from_slice(&0u16.to_le_bytes());
    label.extend_from_slice(&(text.len() as u16).to_le_bytes());
    label.push(0);
    label.extend_from_slice(text.as_bytes());
    let mut sheet_stream = Vec::new();
    sheet_stream.extend_from_slice(&rec(0x0809, &bof_sheet));
    sheet_stream.extend_from_slice(&rec(0x0204, &label));
    sheet_stream.extend_from_slice(&rec(0x000A, &[]));
    let bs_name = b"Sheet1";
    let mut globals_base = rec(0x0809, &bof_global);
    let bs_len = 4 + 4 + 2 + 2 + bs_name.len();
    let sheet_offset = (globals_base.len() + bs_len + 4) as u32;
    let mut bs = Vec::new();
    bs.extend_from_slice(&sheet_offset.to_le_bytes());
    bs.push(0);
    bs.push(0);
    bs.push(bs_name.len() as u8);
    bs.push(0);
    bs.extend_from_slice(bs_name);
    globals_base.extend_from_slice(&rec(0x0085, &bs));
    globals_base.extend_from_slice(&rec(0x000A, &[]));
    globals_base.extend_from_slice(&sheet_stream);
    cfb_v3(&[("Workbook", &globals_base)])
}

fn build_valid_ppt(text: &str) -> Vec<u8> {
    let rec = |ver_inst: u16, rtype: u16, body: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(8 + body.len());
        v.extend_from_slice(&ver_inst.to_le_bytes());
        v.extend_from_slice(&rtype.to_le_bytes());
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(body);
        v
    };
    let persist = rec(0x0000, 0x03F3, &[0u8; 20]);
    let hdr = rec(0x0000, 0x0F9F, &0u32.to_le_bytes());
    let txt = rec(0x0000, 0x0FA8, text.as_bytes());
    let mut slwt_body = Vec::new();
    slwt_body.extend_from_slice(&persist);
    slwt_body.extend_from_slice(&hdr);
    slwt_body.extend_from_slice(&txt);
    let slwt = rec(0x000F, 0x0FF0, &slwt_body);
    let doc = rec(0x000F, 0x03E8, &slwt);
    cfb_v3(&[("PowerPoint Document", &doc)])
}

fn setup_lib(root: &Path, data: &Path) -> Registry {
    let reg = Registry::new(data.to_path_buf());
    reg.add(AddRequest {
        root: root.to_path_buf(),
        scope: "global".into(),
        id: Some("off".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg
}

fn chunks_for(data: &Path, path: &str) -> Vec<(i64, String, String)> {
    let conn = Connection::open(data.join("libraries/off/library.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT id, heading_path, text FROM chunks WHERE path=?1 ORDER BY ord")
        .unwrap();
    stmt.query_map([path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[cfg(windows)]
fn peak_rss_kib() -> u64 {
    // This PID belongs to the indexing child. PowerShell only reads its peak.
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "[Diagnostics.Process]::GetProcessById({}).PeakWorkingSet64",
            std::process::id()
        ))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let bytes: u64 = std::str::from_utf8(&output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    bytes / 1024
}

#[cfg(target_os = "linux")]
fn peak_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .expect("VmHWM must be readable on Linux")
}

#[test]
fn docx_headings_and_merged_cells_repeated_in_pipe_table() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let xml = r#"<?xml version="1.0"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Architecture</w:t></w:r></w:p>
    <w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>Budget Table</w:t></w:r></w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>SpanHeader</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>RegionA</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>100</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
        <w:tc><w:p><w:r><w:t>200</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
    std::fs::write(
        root.join("report.docx"),
        zip(&[("word/document.xml", xml.as_bytes(), true)]),
    )
    .unwrap();
    let reg = setup_lib(&root, &data);
    reg.index("off").unwrap();
    let rows = chunks_for(&data, "report.docx");
    assert!(
        rows.iter()
            .any(|(_, h, _)| h == "Architecture > Budget Table"),
        "{rows:?}"
    );
    let table_chunk = rows
        .iter()
        .find(|(_, _, t)| t.contains("SpanHeader"))
        .unwrap();
    assert!(
        table_chunk.2.contains("| SpanHeader | SpanHeader |"),
        "{}",
        table_chunk.2
    );
    assert!(
        table_chunk.2.contains("| RegionA | 100 |"),
        "{}",
        table_chunk.2
    );
    assert!(
        table_chunk.2.contains("| RegionA | 200 |"),
        "{}",
        table_chunk.2
    );
}

#[test]
fn xlsx_two_sheets_sparse_alignment_and_displayed_formats_including_dates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let wb = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Summary" sheetId="1" r:id="rId1"/><sheet name="Sparse" sheetId="2" r:id="rId2"/></sheets></workbook>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#;
    let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="4"><xf numFmtId="0"/><xf numFmtId="3"/><xf numFmtId="14"/><xf numFmtId="20"/></cellXfs></styleSheet>"#;
    let s1 = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Total</t></is></c><c r="B1" s="1"><v>74810.0839</v></c><c r="C1" s="2"><v>45292</v></c><c r="D1" s="3"><v>0.5</v></c></row></sheetData></worksheet>"#;
    let s2 = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Cost</t></is></c><c r="C1" t="inlineStr"><is><t>Qty</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Books</t></is></c><c r="C2"><v>42</v></c></row><row r="3"><c r="B3"><v>19</v></c><c r="C3"><v>5</v></c></row></sheetData></worksheet>"#;
    std::fs::write(
        root.join("nums.xlsx"),
        zip(&[
            ("xl/workbook.xml", wb.as_bytes(), false),
            ("xl/_rels/workbook.xml.rels", rels.as_bytes(), false),
            ("xl/styles.xml", styles.as_bytes(), false),
            ("xl/worksheets/sheet1.xml", s1.as_bytes(), true),
            ("xl/worksheets/sheet2.xml", s2.as_bytes(), true),
        ]),
    )
    .unwrap();
    let reg = setup_lib(&root, &data);
    reg.index("off").unwrap();
    let rows = chunks_for(&data, "nums.xlsx");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].1, "Sheet: Summary");
    assert!(
        rows[0]
            .2
            .contains("| Total | 74,810 | 2024-01-01 | 12:00 |"),
        "{}",
        rows[0].2
    );
    assert_eq!(rows[1].1, "Sheet: Sparse");
    let backend = wefton_library::keyword::Fts5Backend::new(|s| {
        s.split_whitespace().map(str::to_lowercase).collect()
    });
    for (number, expected) in [
        (1, Some("Sheet: Summary")),
        (2, Some("Sheet: Sparse")),
        (9, None),
    ] {
        let req =
            wefton_library::search::HybridFindRequest::new(format!("xlsx sheet {number} Books"));
        let found = reg.hybrid_find(&backend, None, None, &req).unwrap();
        assert_eq!(
            found.hits.first().map(|hit| hit.heading_path.as_str()),
            expected,
            "{found:?}"
        );
    }
    assert!(rows[1].2.contains("| Books |  | 42 |"), "{}", rows[1].2);
    assert!(rows[1].2.contains("|  | 19 | 5 |"), "{}", rows[1].2);
}

fn build_pptx(slide2_body: &str, reversed_order: bool, include_slide_rels: bool) -> Vec<u8> {
    let slide = |title: &str, body: &str| {
        format!(
            r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:txBody><a:p><a:r><a:t>{body}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        )
    };
    let notes = |note: &str| {
        format!(
            r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{note}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#
        )
    };
    let rels = |n: usize| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide{n}.xml"/></Relationships>"#
        )
    };
    let pres_order = if reversed_order {
        r#"<p:sldId id="258" r:id="rId3"/><p:sldId id="257" r:id="rId2"/><p:sldId id="256" r:id="rId1"/>"#
    } else {
        r#"<p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/><p:sldId id="258" r:id="rId3"/>"#
    };
    let pres = format!(
        r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst>{pres_order}</p:sldIdLst></p:presentation>"#
    );
    let pres_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide3.xml"/></Relationships>"#;
    let s1 = slide("Intro", "alpha body");
    let s2 = slide("Middle", slide2_body);
    let s3 = slide("Closing", "gamma body");
    let n1 = notes("speaker note one");
    let n2 = notes("speaker note two");
    let n3 = notes("speaker note three");
    let r1 = rels(1);
    let r2 = rels(2);
    let r3 = rels(3);
    let mut entries: Vec<(&str, &[u8], bool)> = vec![
        ("ppt/presentation.xml", pres.as_bytes(), false),
        (
            "ppt/_rels/presentation.xml.rels",
            pres_rels.as_bytes(),
            false,
        ),
        ("ppt/slides/slide1.xml", s1.as_bytes(), true),
        ("ppt/slides/slide2.xml", s2.as_bytes(), true),
        ("ppt/slides/slide3.xml", s3.as_bytes(), true),
        ("ppt/notesSlides/notesSlide1.xml", n1.as_bytes(), true),
        ("ppt/notesSlides/notesSlide2.xml", n2.as_bytes(), true),
        ("ppt/notesSlides/notesSlide3.xml", n3.as_bytes(), true),
    ];
    if include_slide_rels {
        entries.push(("ppt/slides/_rels/slide1.xml.rels", r1.as_bytes(), false));
        entries.push(("ppt/slides/_rels/slide2.xml.rels", r2.as_bytes(), false));
        entries.push(("ppt/slides/_rels/slide3.xml.rels", r3.as_bytes(), false));
    }
    zip(&entries)
}

#[test]
fn pptx_notes_belong_only_to_the_slide_that_links_them() {
    use wefton_library::keyword::Fts5Backend;
    use wefton_library::search::HybridFindRequest;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    let opening = b"<p:sld><a:p><a:r><a:t>Opening</a:t></a:r></a:p></p:sld>";
    let closing = b"<p:sld><a:p><a:r><a:t>Closing</a:t></a:r></a:p></p:sld>";
    let layout =
        r#"<Relationship Id="rId1" Type="slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#;
    let first = format!("<Relationships>{layout}</Relationships>");
    let second = format!(
        r#"<Relationships>{layout}<Relationship Id="rId2" Type="notesSlide" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#
    );
    let note = b"<p:notes><a:p><a:r><a:t>Amethyst award</a:t></a:r></a:p></p:notes>";
    let reg = setup_lib(&root, &tmp.path().join("data"));
    let backend = Fts5Backend::new(|s| s.split_whitespace().map(str::to_lowercase).collect());
    for has_layout in [true, false] {
        let mut entries: Vec<(&str, &[u8], bool)> = vec![
            ("ppt/slides/slide1.xml", opening, true),
            ("ppt/slides/slide2.xml", closing, true),
            ("ppt/slides/_rels/slide2.xml.rels", second.as_bytes(), true),
            ("ppt/notesSlides/notesSlide1.xml", note, true),
        ];
        if has_layout {
            entries.push(("ppt/slides/_rels/slide1.xml.rels", first.as_bytes(), true));
        }
        std::fs::write(root.join("talk.pptx"), zip(&entries)).unwrap();
        reg.index_with_backends("off", Some(&backend), None, true)
            .unwrap();
        let hits = reg
            .hybrid_find(&backend, None, None, &HybridFindRequest::new("amethyst"))
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].heading_path, "Slide 2");
        assert!(hits[0].snippet.contains("Closing"), "{hits:?}");
        let missing = reg
            .hybrid_find(&backend, None, None, &HybridFindRequest::new("slide 3"))
            .unwrap();
        assert!(missing.hits.is_empty(), "{missing:?}");
    }
}

#[test]
fn pptx_slides_in_presentation_order_with_per_slide_notes_and_incremental_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let deck = root.join("deck.pptx");
    std::fs::write(&deck, build_pptx("beta original", false, true)).unwrap();
    let reg = setup_lib(&root, &data);
    reg.index("off").unwrap();
    let before = chunks_for(&data, "deck.pptx");
    assert_eq!(before.len(), 6, "{before:?}");
    assert_eq!(before[0].1, "Slide 1: Intro");
    assert!(before[1].2.contains("speaker note one"));
    assert_eq!(before[2].1, "Slide 2: Middle");
    assert!(before[3].2.contains("speaker note two"));
    assert_eq!(before[4].1, "Slide 3: Closing");
    assert!(before[5].2.contains("speaker note three"));

    std::fs::write(&deck, build_pptx("beta edited", false, true)).unwrap();
    reg.index("off").unwrap();
    let after = chunks_for(&data, "deck.pptx");
    assert_eq!(before[0].0, after[0].0);
    assert_eq!(before[1].0, after[1].0);
    assert_ne!(before[2].0, after[2].0);
    assert_eq!(before[4].0, after[4].0);
    assert_eq!(before[5].0, after[5].0);

    let reordered = root.join("reordered.pptx");
    std::fs::write(&reordered, build_pptx("beta", true, false)).unwrap();
    reg.index("off").unwrap();
    let r = chunks_for(&data, "reordered.pptx");
    assert_eq!(r.len(), 6, "{r:?}");
    assert_eq!(r[0].1, "Slide 1: Closing");
    assert!(r[1].2.contains("speaker note three"), "{r:?}");
    assert_eq!(r[2].1, "Slide 2: Middle");
    assert!(r[3].2.contains("speaker note two"), "{r:?}");
    assert_eq!(r[4].1, "Slide 3: Intro");
    assert!(r[5].2.contains("speaker note one"), "{r:?}");
}

#[test]
fn odt_merged_table_odp_notes_ods_caps_and_17mb_odt_allowed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();

    let odt_xml = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:text><text:h text:outline-level="1">Spec</text:h><table:table><table:table-row><table:table-cell table:number-columns-spanned="2"><text:p>X</text:p></table:table-cell><table:covered-table-cell/><table:table-cell><text:p>Y</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell><text:p>L</text:p></table:table-cell><table:table-cell><text:p>M</text:p></table:table-cell><table:table-cell><text:p>R</text:p></table:table-cell></table:table-row></table:table></office:text></office:document-content>"#;
    std::fs::write(
        root.join("doc.odt"),
        zip(&[("content.xml", odt_xml.as_bytes(), true)]),
    )
    .unwrap();

    let big_comment = "x".repeat(17_000_000);
    let odt_17m = format!(
        "<office:document-content><!--{big_comment}--><office:text><text:p>StillUnder64MB</text:p></office:text></office:document-content>"
    );
    std::fs::write(
        root.join("large17m.odt"),
        zip(&[("content.xml", odt_17m.as_bytes(), true)]),
    )
    .unwrap();

    let odp_xml = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:presentation><draw:page draw:name="Opening"><draw:frame><draw:text-box><text:p>SlideBody</text:p></draw:text-box></draw:frame><presentation:notes><draw:frame><draw:text-box><text:p>OdpSpeakerNote</text:p></draw:text-box></draw:frame></presentation:notes></draw:page></office:presentation></office:body></office:document-content>"#;
    std::fs::write(
        root.join("talk.odp"),
        zip(&[("content.xml", odp_xml.as_bytes(), true)]),
    )
    .unwrap();

    let ods_70 = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Seventy"><table:table-row table:number-rows-repeated="70"><table:table-cell><text:p>RowItem</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
    std::fs::write(
        root.join("seventy.ods"),
        zip(&[("content.xml", ods_70.as_bytes(), true)]),
    )
    .unwrap();

    let ods_cap = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Huge"><table:table-row table:number-rows-repeated="3"><table:table-cell><text:p>RepPrefix</text:p></table:table-cell><table:table-cell table:number-columns-repeated="99999"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
    std::fs::write(
        root.join("capped.ods"),
        zip(&[("content.xml", ods_cap.as_bytes(), true)]),
    )
    .unwrap();

    let reg = setup_lib(&root, &data);
    let idx = reg.index("off").unwrap().json();
    let odt_rows = chunks_for(&data, "doc.odt");
    assert!(
        odt_rows[0].2.contains("| X | X | Y |"),
        "covered-table-cell must not add extra blank column: {odt_rows:?}"
    );
    let big_rows = chunks_for(&data, "large17m.odt");
    assert!(
        big_rows
            .iter()
            .any(|(_, _, t)| t.contains("StillUnder64MB")),
        "{big_rows:?}"
    );
    let skipped = idx["skipped"].as_array().unwrap();
    assert!(
        !skipped.iter().any(|s| s["path"] == "large17m.odt"),
        "{idx}"
    );
    let odp_rows = chunks_for(&data, "talk.odp");
    assert!(
        odp_rows
            .iter()
            .any(|(_, h, t)| h == "Slide 1: Opening > Notes" && t.contains("OdpSpeakerNote")),
        "{odp_rows:?}"
    );
    let seventy_rows = chunks_for(&data, "seventy.ods");
    let count_70 = seventy_rows
        .iter()
        .map(|(_, _, t)| t.matches("| RowItem |").count())
        .sum::<usize>();
    assert_eq!(count_70, 70, "70 repeated rows must not truncate at 64");
    let ods_rows = chunks_for(&data, "capped.ods");
    assert!(
        ods_rows.iter().any(|(_, _, t)| t.contains("RepPrefix")),
        "capped ODS must retain allowed prefix: {ods_rows:?}"
    );
    assert!(
        skipped
            .iter()
            .any(|s| s["path"] == "capped.ods" && s["reason"] == "cap:cells"),
        "{idx}"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn odf_bomb_stays_under_200mb_peak_rss_in_isolated_process() {
    if let Some(root_os) = std::env::var_os("WEFTON_UDB10_RSS_ROOT") {
        let root = std::path::PathBuf::from(root_os);
        let tmp_data = tempfile::tempdir().unwrap();
        let data = tmp_data.path().join("data");
        let reg = setup_lib(&root, &data);
        let idx = reg.index("off").unwrap().json();
        let skipped = idx["skipped"].as_array().unwrap();
        assert!(
            skipped
                .iter()
                .any(|s| s["path"] == "bomb.ods" && s["reason"] == "cap:size"),
            "{idx}"
        );
        assert!(
            skipped
                .iter()
                .any(|s| s["path"] == "bomb65m.odt" && s["reason"] == "cap:size"),
            "{idx}"
        );
        assert!(!chunks_for(&data, "bomb.ods").is_empty());
        assert!(
            chunks_for(&data, "bomb65m.odt")
                .iter()
                .any(|(_, _, t)| t.contains("PrefixBefore64M"))
        );
        let peak = peak_rss_kib();
        println!("UDB10_PEAK_RSS_KIB={peak}");
        assert!(
            (1..200 * 1024).contains(&peak),
            "ODF bomb peak RSS {peak} KiB must be positive and below 200 MiB"
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let cell = "Z".repeat(10_000);
    let ods_bomb = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Bomb"><table:table-row table:number-rows-repeated="2500"><table:table-cell><text:p>{cell}</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
    );
    std::fs::write(
        root.join("bomb.ods"),
        zip(&[("content.xml", ods_bomb.as_bytes(), true)]),
    )
    .unwrap();
    // The archive contains the same 66 MiB XML comment used to cross the
    // decompressed-size limit, prepared once to avoid recompressing it per run.
    let encoded = include_str!("udb10_office/bomb65m.odt.hex.txt").trim();
    assert_eq!(encoded.len() % 2, 0);
    let archive: Vec<u8> = encoded
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    std::fs::write(root.join("bomb65m.odt"), archive).unwrap();
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .arg("--exact")
        .arg("odf_bomb_stays_under_200mb_peak_rss_in_isolated_process")
        .arg("--nocapture")
        .env("WEFTON_UDB10_RSS_ROOT", &root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let peak = stdout
        .lines()
        .find(|line| line.contains("UDB10_PEAK_RSS_KIB="))
        .unwrap_or_else(|| panic!("missing peak RSS: {stdout}"));
    println!("{peak}");
}

#[test]
fn corrupting_previously_valid_docx_zip_or_xml_keeps_old_chunks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Keep Me</w:t></w:r></w:p></w:body></w:document>"#;
    let file = root.join("keep.docx");
    std::fs::write(&file, zip(&[("word/document.xml", xml.as_bytes(), true)])).unwrap();
    let reg = setup_lib(&root, &data);
    reg.index("off").unwrap();
    let before = chunks_for(&data, "keep.docx");
    assert_eq!(before.len(), 1);
    assert!(before[0].2.contains("Keep Me"));

    let truncated_xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>"#;
    std::fs::write(
        &file,
        zip(&[("word/document.xml", truncated_xml.as_slice(), true)]),
    )
    .unwrap();
    let re_xml = reg.index("off").unwrap().json();
    assert_eq!(re_xml["files_deleted"], 0, "{re_xml}");
    assert!(
        re_xml["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["path"] == "keep.docx" && s["reason"] == "office-corrupt"),
        "{re_xml}"
    );
    assert_eq!(
        chunks_for(&data, "keep.docx"),
        before,
        "truncated XML inside valid ZIP must keep old chunks and ids"
    );

    std::fs::write(&file, b"corrupted bytes not a zip").unwrap();
    let re_zip = reg.index("off").unwrap().json();
    assert_eq!(re_zip["files_deleted"], 0, "{re_zip}");
    assert_eq!(chunks_for(&data, "keep.docx"), before);
}

#[test]
fn legacy_doc_xls_ppt_extract_text_and_skip_corrupt_siblings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("good.doc"), build_valid_doc("LegacyDocMarker")).unwrap();
    std::fs::write(root.join("good.xls"), build_valid_xls("LegacyXlsMarker")).unwrap();
    std::fs::write(root.join("good.ppt"), build_valid_ppt("LegacyPptMarker")).unwrap();
    std::fs::write(root.join("bad.doc"), b"not ole2").unwrap();
    std::fs::write(root.join("bad.xls"), b"not ole2").unwrap();
    std::fs::write(root.join("bad.ppt"), b"not ole2").unwrap();
    std::fs::write(root.join("ok.txt"), "healthy sibling").unwrap();
    let reg = setup_lib(&root, &data);
    let res = reg.index("off").unwrap().json();
    assert_eq!(res["files_scanned"], 7, "{res}");
    assert_eq!(res["skipped"].as_array().unwrap().len(), 3, "{res}");
    for (file, marker) in [
        ("good.doc", "LegacyDocMarker"),
        ("good.xls", "LegacyXlsMarker"),
        ("good.ppt", "LegacyPptMarker"),
    ] {
        let rows = chunks_for(&data, file);
        assert!(
            rows.iter().any(|(_, _, t)| t.contains(marker)),
            "{file} missing {marker}: {rows:?}"
        );
    }
    assert_eq!(chunks_for(&data, "ok.txt").len(), 1);
}

#[test]
fn library_find_slide_and_notes_share_one_location() {
    use wefton_library::keyword::Fts5Backend;
    use wefton_library::search::HybridFindRequest;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("talk.pptx"), build_pptx("orchard", false, true)).unwrap();
    let reg = setup_lib(&root, &tmp.path().join("data"));
    let backend = Fts5Backend::new(|s| s.split_whitespace().map(str::to_lowercase).collect());
    reg.index_with_backends("off", Some(&backend), None, true)
        .unwrap();
    for query in ["slide 9 speaker notes", "slide  99 orchard"] {
        let req = HybridFindRequest::new(query);
        let found = reg.hybrid_find(&backend, None, None, &req).unwrap();
        assert!(found.hits.is_empty(), "{found:?}");
        assert!(found.notice.unwrap().contains("No close match"));
    }
    for query in [
        "簡報 中間 一頁 備忘稿",
        "簡報第2張",
        "投影片 第 ２ 頁",
        "slide 2 speaker notes",
        "orchard",
    ] {
        let req = HybridFindRequest::new(query);
        let found = reg.hybrid_find(&backend, None, None, &req).unwrap();
        let first = &found.hits[0];
        assert_eq!(first.heading_path, "Slide 2: Middle", "{found:?}");
        assert!(first.snippet.contains("orchard"), "{found:?}");
        assert!(first.snippet.contains("speaker note two"), "{found:?}");
        assert!(!first.snippet.contains("note one"), "{found:?}");
        assert_eq!((first.line_start, first.line_end), (1, 4));
        assert_eq!(
            found
                .hits
                .iter()
                .filter(|h| h.heading_path == first.heading_path)
                .count(),
            1
        );
    }
}

#[test]
fn office_read_timeout_removes_stale_hits_until_retry() {
    use wefton_library::keyword::Fts5Backend;
    use wefton_library::search::{FindMode, HybridFindRequest};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("talk.pptx");
    std::fs::write(&file, build_pptx("orchard", false, true)).unwrap();
    std::fs::write(root.join("note.txt"), "sibling").unwrap();
    let reg = setup_lib(&root, &data);
    let backend = Fts5Backend::new(|s| s.split_whitespace().map(str::to_lowercase).collect());
    let index = |r: &Registry| {
        r.index_with_backends("off", Some(&backend), None, true)
            .unwrap()
            .json()
    };
    let count = |word: &str| {
        let mut req = HybridFindRequest::new(word);
        req.mode = FindMode::Keyword;
        reg.hybrid_find(&backend, None, None, &req)
            .unwrap()
            .hits
            .len()
    };
    index(&reg);
    assert_eq!(count("orchard"), 1);
    std::fs::write(&file, build_pptx("vineyard", false, true)).unwrap();
    let report = index(&Registry::new(data.clone()).with_pdf_timeout(std::time::Duration::ZERO));
    assert_eq!(report["skipped"][0]["reason"], "office-timeout", "{report}");
    assert_eq!(count("orchard"), 0);
    assert_eq!(count("sibling"), 1);
    index(&reg);
    assert_eq!(count("vineyard"), 1);
    assert_eq!(count("orchard"), 0);
}

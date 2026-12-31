//! ACCEPTANCE:
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Instant;
use wefton_foundation::core_error::JsonValue;
use wefton_library::ingest::pdf_detect::{
    PageSignals, REASON_PDFIUM_UNAVAILABLE, ROUTER2_NUMERIC_GRID_THRESHOLD, Tier2Reason, WordBox,
    classify_page, compute_garbled_ratio, compute_numeric_grid, render_page,
};

#[test]
fn detect4_and_router2_all_edges_and_60_page_corpus_precision_recall() {
    let mut corpus: Vec<(PageSignals, Option<Tier2Reason>)> = Vec::new();

    for _ in 0..15 {
        corpus.push((
            PageSignals {
                text_chars: 1200,
                garbled_ratio: 0.0,
                image_area_ratio: 0.0,
                image_cover: 0.0,
                invisible_text_ratio: 0.0,
                visible_chars_before_cover: 1200,
                visible_chars_after_cover: 0,
                ruling_lines: 4,
                rectangles: 2,
                numeric_grid: 0.2,
                digit_ratio: 0.05,
            },
            None,
        ));
    }

    for _ in 0..10 {
        corpus.push((
            PageSignals {
                text_chars: 0,
                image_area_ratio: 0.95,
                image_cover: 0.95,
                ..Default::default()
            },
            Some(Tier2Reason::Scan),
        ));
    }

    for _ in 0..10 {
        corpus.push((
            PageSignals {
                text_chars: 1000,
                garbled_ratio: 0.0,
                image_area_ratio: 0.9,
                image_cover: 0.9,
                invisible_text_ratio: 1.0,
                visible_chars_before_cover: 0,
                visible_chars_after_cover: 0,
                ..Default::default()
            },
            Some(Tier2Reason::HiddenTextLayer),
        ));
    }

    for _ in 0..10 {
        corpus.push((
            PageSignals {
                text_chars: 120,
                garbled_ratio: 0.0,
                image_area_ratio: 0.85,
                image_cover: 0.85,
                invisible_text_ratio: 0.0,
                visible_chars_before_cover: 0,
                visible_chars_after_cover: 120,
                ..Default::default()
            },
            None,
        ));
    }

    for _ in 0..10 {
        let mut s = "abcdefghij".repeat(8);
        s.push_str(&"\u{FFFD}\u{E001}".repeat(10));
        let (chars, gr) = compute_garbled_ratio(&s);
        assert!(gr >= 0.19, "garbled_ratio={gr}");
        corpus.push((
            PageSignals {
                text_chars: chars,
                garbled_ratio: gr,
                ..Default::default()
            },
            Some(Tier2Reason::Scan),
        ));
    }

    for _ in 0..5 {
        corpus.push((
            PageSignals {
                text_chars: 400,
                ruling_lines: 40,
                rectangles: 40,
                ..Default::default()
            },
            Some(Tier2Reason::HardTable),
        ));
    }

    for _ in 0..5 {
        corpus.push((
            PageSignals {
                text_chars: 400,
                ruling_lines: 40,
                rectangles: 39,
                ..Default::default()
            },
            None,
        ));
    }

    assert!(corpus.len() >= 60);
    let mut tp = 0usize;
    let mut fp = 0usize;
    let mut fn_ = 0usize;
    let mut latencies_us = Vec::with_capacity(corpus.len());

    for (signals, expected) in &corpus {
        let t0 = Instant::now();
        let got = classify_page(signals);
        latencies_us.push(t0.elapsed().as_micros());
        assert_eq!(got, *expected, "signals={signals:?}");
        match (got.is_some(), expected.is_some()) {
            (true, true) => tp += 1,
            (true, false) => fp += 1,
            (false, true) => fn_ += 1,
            (false, false) => {}
        }
    }
    let recall = tp as f64 / (tp + fn_) as f64;
    let precision = tp as f64 / (tp + fp) as f64;
    assert_eq!(recall, 1.0);
    assert_eq!(precision, 1.0);
    latencies_us.sort_unstable();
    let p95 = latencies_us[(latencies_us.len() * 95) / 100];
    assert!(p95 < 10_000, "p95 detect too slow: {p95} us");
}

#[test]
fn dense_digit_table_without_rulings_never_exceeds_numeric_grid_threshold() {
    let mut words = Vec::new();
    for row in 0..20 {
        for col in 0..6 {
            words.push(WordBox {
                text: format!("{}", (row + 1) * (col + 10)),
                x0: 72.0 + (col as f64) * 64.0,
                top: 100.0 + (row as f64) * 16.0,
            });
        }
    }
    let ratio = compute_numeric_grid(&words);
    assert_eq!(ratio, 1.0);
    assert!(ratio < ROUTER2_NUMERIC_GRID_THRESHOLD);
    let signals = PageSignals {
        text_chars: 500,
        numeric_grid: ratio,
        ruling_lines: 0,
        rectangles: 0,
        ..Default::default()
    };
    assert_eq!(classify_page(&signals), None);
}

#[test]
fn render_without_a_library_refuses_with_the_pdfium_reason() {
    let err = render_page(Path::new("a.pdf"), 1, 150).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(REASON_PDFIUM_UNAVAILABLE.to_owned()))
    );
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_indexing_flags_scan_hidden_and_hard_table_and_clears_on_edit() {
    use rusqlite::Connection;
    use wefton_library::{AddRequest, Registry};

    fn make_pdf(streams: &[&str]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];
        let mut obj = |n: usize, body: &str| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
        };
        let kids: Vec<String> = (0..streams.len())
            .map(|i| format!("{} 0 R", 4 + i * 2))
            .collect();
        obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        obj(
            2,
            &format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                streams.len()
            ),
        );
        obj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        for (i, stream) in streams.iter().enumerate() {
            let page_id = 4 + i * 2;
            let content_id = page_id + 1;
            obj(
                page_id,
                &format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
                ),
            );
            obj(
                content_id,
                &format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                ),
            );
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes(),
        );
        for off in &offsets[1..] {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        out
    }

    let born_text = "BT /F1 12 Tf 72 720 Td (This is a clear born digital PDF page with plenty of readable English text for indexing.) Tj ET";
    let empty_scan = "q 600 0 0 780 0 0 cm Q";
    let mut table_80 = String::from(born_text);
    table_80.push('\n');
    for i in 0..80 {
        table_80.push_str(&format!("10 {} 200 10 re S\n", 10 + i * 8));
    }
    let mut table_79 = String::from(born_text);
    table_79.push('\n');
    for i in 0..79 {
        table_79.push_str(&format!("10 {} 200 10 re S\n", 10 + i * 8));
    }
    let hidden = format!(
        "q 600 0 0 780 0 0 cm /Im1 Do Q\nBT /F1 12 Tf 3 Tr 72 720 Td ({}) Tj ET",
        "HiddenOCRWord ".repeat(40)
    );

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let pdf_path = root.join("sample.pdf");
    std::fs::write(
        &pdf_path,
        make_pdf(&[born_text, empty_scan, &table_80, &table_79, &hidden]),
    )
    .unwrap();

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("pdfdet".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("pdfdet").unwrap();

    let conn = Connection::open(data.join("libraries/pdfdet/library.db")).unwrap();
    let metas = |conn: &Connection| -> Vec<(i64, serde_json::Value)> {
        let mut stmt = conn
            .prepare("SELECT id, meta FROM chunks WHERE path='sample.pdf' ORDER BY ord")
            .unwrap();
        stmt.query_map([], |r| {
            let s: String = r.get(1)?;
            Ok((r.get(0)?, serde_json::from_str(&s).unwrap()))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    };
    let before = metas(&conn);
    assert_eq!(before.len(), 5, "{before:?}");
    assert!(before[0].1.get("needs_tier2").is_none(), "{:?}", before[0]);
    assert_eq!(before[1].1["tier2_reason"], "scan", "{:?}", before[1]);
    assert_eq!(before[2].1["tier2_reason"], "hard-table", "{:?}", before[2]);
    assert!(before[3].1.get("needs_tier2").is_none(), "{:?}", before[3]);
    assert_eq!(
        before[4].1["tier2_reason"], "hidden-text-layer",
        "{:?}",
        before[4]
    );

    std::fs::write(
        &pdf_path,
        make_pdf(&[born_text, born_text, &table_80, &table_79, &hidden]),
    )
    .unwrap();
    reg.index("pdfdet").unwrap();
    let after = metas(&conn);
    assert!(after[1].1.get("needs_tier2").is_none(), "{:?}", after[1]);
    assert_ne!(
        before[1].0, after[1].0,
        "edited scan page must get new chunk id"
    );
}

#[test]
fn pdfium_renderer_refuses_bilingually_when_native_lib_absent_and_validates_args() {
    use wefton_library::ingest::pdf_detect::{PageRenderer, PdfiumPageRenderer};

    let tmp = tempfile::tempdir().unwrap();
    let renderer = PdfiumPageRenderer::new(Some(tmp.path().to_path_buf()));
    let dummy_pdf = tmp.path().join("dummy.pdf");
    std::fs::write(&dummy_pdf, b"%PDF-1.4\n%%EOF\n").unwrap();

    let bad_arg = renderer.render_page(&dummy_pdf, 0, 150).unwrap_err();
    assert!(bad_arg.message.contains("頁碼"), "{}", bad_arg.message);

    let bad_dpi = renderer.render_page(&dummy_pdf, 1, 70_000).unwrap_err();
    assert_eq!(
        bad_dpi.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(bad_dpi.message.contains("DPI"), "{}", bad_dpi.message);

    let fake_lib = tmp.path().join("libpdfium.so");
    std::fs::write(&fake_lib, b"not-a-real-pdfium-so").unwrap();
    let expected_hex: String = Sha256::digest(b"different-expected-bytes")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mismatch = PdfiumPageRenderer::with_library(fake_lib.clone())
        .with_expected_sha256(expected_hex.clone())
        .render_page(&dummy_pdf, 1, 150)
        .unwrap_err();
    assert!(
        mismatch.message.contains("SHA-256 mismatch"),
        "must reject before dlopen: {}",
        mismatch.message
    );
    assert_eq!(
        mismatch.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "pdfium_unavailable".into()
        ))
    );

    std::fs::write(tmp.path().join("libpdfium.so.sha256"), &expected_hex).unwrap();
    let sidecar_mismatch = PdfiumPageRenderer::with_library(fake_lib)
        .render_page(&dummy_pdf, 1, 150)
        .unwrap_err();
    assert!(
        sidecar_mismatch.message.contains("SHA-256 mismatch"),
        "sidecar pin must reject before dlopen: {}",
        sidecar_mismatch.message
    );

    let missing = renderer.render_page(&dummy_pdf, 1, 150).unwrap_err();
    assert!(
        missing.message.contains("PDFium 轉圖元件不可用"),
        "{}",
        missing.message
    );
    assert_eq!(
        missing.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "pdfium_unavailable".into()
        ))
    );
}

#[cfg(feature = "pdf")]
#[test]
fn tr_render_mode_is_restored_across_q_and_real_60_page_pdf_corpus() {
    use pdf_oxide::document::PdfDocument;
    use wefton_library::ingest::pdf_detect::extract_page_signals;

    fn make_pdf(streams: &[String]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];
        let mut obj = |n: usize, body: &str| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
        };
        let kids: Vec<String> = (0..streams.len())
            .map(|i| format!("{} 0 R", 4 + i * 2))
            .collect();
        obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        obj(
            2,
            &format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                streams.len()
            ),
        );
        obj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        for (i, stream) in streams.iter().enumerate() {
            let page_id = 4 + i * 2;
            let content_id = page_id + 1;
            obj(
                page_id,
                &format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
                ),
            );
            obj(
                content_id,
                &format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                ),
            );
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes(),
        );
        for off in &offsets[1..] {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        out
    }

    let born = "BT /F1 12 Tf 72 720 Td (Clear born digital PDF page with plenty of readable English text.) Tj ET".to_owned();
    let tr_restore = format!(
        "q 600 0 0 780 0 0 cm /Im1 Do Q\nq 3 Tr BT /F1 12 Tf 72 720 Td (hi) Tj ET Q\nBT /F1 12 Tf 72 700 Td ({}) Tj ET",
        "VisibleAfterRestore ".repeat(15)
    );
    let scan = "q 600 0 0 780 0 0 cm Q".to_owned();
    let hidden = format!(
        "q 600 0 0 780 0 0 cm /Im1 Do Q\nBT /F1 12 Tf 3 Tr 72 720 Td ({}) Tj ET",
        "HiddenOCRWord ".repeat(20)
    );
    let mut table_80 = born.clone();
    table_80.push('\n');
    for i in 0..80 {
        table_80.push_str(&format!("10 {} 200 10 re S\n", 10 + i * 8));
    }
    let mut table_79 = born.clone();
    table_79.push('\n');
    for i in 0..79 {
        table_79.push_str(&format!("10 {} 200 10 re S\n", 10 + i * 8));
    }

    let mut streams = Vec::new();
    let mut expected = Vec::new();
    for _ in 0..20 {
        streams.push(born.clone());
        expected.push(None);
    }
    for _ in 0..10 {
        streams.push(tr_restore.clone());
        expected.push(None);
    }
    for _ in 0..12 {
        streams.push(scan.clone());
        expected.push(Some(Tier2Reason::Scan));
    }
    for _ in 0..12 {
        streams.push(hidden.clone());
        expected.push(Some(Tier2Reason::HiddenTextLayer));
    }
    for _ in 0..6 {
        streams.push(table_80.clone());
        expected.push(Some(Tier2Reason::HardTable));
    }
    for _ in 0..5 {
        streams.push(table_79.clone());
        expected.push(None);
    }
    assert!(streams.len() >= 60);

    let pdf_bytes = make_pdf(&streams);
    let mut doc = PdfDocument::from_bytes(pdf_bytes).unwrap();
    let mut tp = 0usize;
    let mut fp = 0usize;
    let mut fn_ = 0usize;
    let mut latencies_us = Vec::with_capacity(streams.len());
    for (idx, exp) in expected.iter().enumerate() {
        let t0 = Instant::now();
        let text = doc.extract_text(idx).unwrap();
        let signals = extract_page_signals(&mut doc, idx, &text);
        let got = classify_page(&signals);
        latencies_us.push(t0.elapsed().as_micros());
        if idx == 20 {
            assert!(
                signals.invisible_text_ratio < 0.1,
                "Tr 3 leaked past Q: {signals:?}"
            );
            assert!(signals.visible_chars_after_cover > 100, "{signals:?}");
        }
        assert_eq!(got, *exp, "page {} signals={signals:?}", idx + 1);
        match (got.is_some(), exp.is_some()) {
            (true, true) => tp += 1,
            (true, false) => fp += 1,
            (false, true) => fn_ += 1,
            (false, false) => {}
        }
    }
    assert_eq!(tp as f64 / (tp + fn_) as f64, 1.0);
    assert_eq!(tp as f64 / (tp + fp) as f64, 1.0);
    latencies_us.sort_unstable();
    let p95 = latencies_us[(latencies_us.len() * 95) / 100];
    assert!(p95 < 10_000, "real 65-page PDF p95 too slow: {p95} us");
}

#[test]
fn round4_pdfium_invalid_pin_stops_before_binding() {
    use wefton_library::ingest::pdf_detect::{PageRenderer, PdfiumPageRenderer};
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("libpdfium.so");
    std::fs::write(&lib, b"invalid library").unwrap();
    let pin = tmp.path().join("libpdfium.so.sha256");
    let check = || {
        let err = PdfiumPageRenderer::with_library(lib.clone())
            .render_page(Path::new("unused.pdf"), 1, 100)
            .unwrap_err();
        assert!(err.message.contains("SHA-256"), "{err:?}");
    };
    for bad in ["", "not-a-hash", &"z".repeat(64)] {
        std::fs::write(&pin, bad).unwrap();
        check();
    }
    std::fs::remove_file(&pin).unwrap();
    std::fs::create_dir(&pin).unwrap();
    check();
    #[cfg(unix)]
    {
        std::fs::remove_dir(&pin).unwrap();
        std::os::unix::fs::symlink("missing", &pin).unwrap();
        check();
    }
}

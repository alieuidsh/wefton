use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const OLD_MIN_TEXT_CHARS: usize = 30;
pub const OLD_GARBLED_RATIO: f64 = 0.10;
pub const OLD_IMAGE_AREA_RATIO: f64 = 0.50;
pub const OLD_IMAGE_MAX_TEXT_CHARS: usize = 200;
pub const HIDDEN_IMAGE_COVER_THRESHOLD: f64 = 0.50;
pub const HIDDEN_INVISIBLE_RATIO_THRESHOLD: f64 = 0.50;
pub const ROUTER2_NUMERIC_GRID_THRESHOLD: f64 = 1.01;
pub const ROUTER2_RULING_RECT_THRESHOLD: usize = 80;
pub const ROUTER2_LINE_BIN_PT: f64 = 4.0;
pub const ROUTER2_X0_BIN_PT: f64 = 8.0;
pub const ROUTER2_MIN_SHARED_WORDS: usize = 3;

pub const REASON_PDFIUM_UNAVAILABLE: &str = "pdfium_unavailable";
/// Test builds only: a release build never loads a native library
/// from the environment.
#[cfg(feature = "test-runtime")]
pub const PDFIUM_LIB_ENV: &str = "WEFTON_PDFIUM_LIB";
pub const PDFIUM_LIB_NAME_LINUX: &str = "libpdfium.so";
pub const PDFIUM_LIB_NAME_WINDOWS: &str = "pdfium.dll";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier2Reason {
    Scan,
    HiddenTextLayer,
    HardTable,
}

impl Tier2Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scan => "scan",
            Self::HiddenTextLayer => "hidden-text-layer",
            Self::HardTable => "hard-table",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "scan" => Some(Self::Scan),
            "hidden-text-layer" => Some(Self::HiddenTextLayer),
            "hard-table" => Some(Self::HardTable),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageSignals {
    pub text_chars: usize,
    pub garbled_ratio: f64,
    pub image_area_ratio: f64,
    pub image_cover: f64,
    pub invisible_text_ratio: f64,
    pub visible_chars_before_cover: usize,
    pub visible_chars_after_cover: usize,
    pub ruling_lines: usize,
    pub rectangles: usize,
    pub numeric_grid: f64,
    pub digit_ratio: f64,
}

#[derive(Clone, Debug)]
pub struct WordBox {
    pub text: String,
    pub x0: f64,
    pub top: f64,
}

pub fn compute_garbled_ratio(text: &str) -> (usize, f64) {
    let mut total = 0usize;
    let mut garbled = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"(cid:")
            && let Some(close) = bytes[i + 5..].iter().position(|&b| b == b')')
            && bytes[i + 5..i + 5 + close]
                .iter()
                .all(|b| b.is_ascii_digit())
            && close > 0
        {
            total += 1;
            garbled += 1;
            i += 6 + close;
            continue;
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
        if ch.is_whitespace() {
            continue;
        }
        total += 1;
        let code = ch as u32;
        if ch == '\u{FFFD}'
            || (0xE000..=0xF8FF).contains(&code)
            || (0xF0000..=0xFFFFD).contains(&code)
            || (0x100000..=0x10FFFD).contains(&code)
        {
            garbled += 1;
        }
    }
    let ratio = if total == 0 {
        0.0
    } else {
        garbled as f64 / total as f64
    };
    (total, ratio)
}

pub fn compute_digit_ratio(text: &str) -> f64 {
    let mut total = 0usize;
    let mut digits = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        total += 1;
        if ch.is_ascii_digit() {
            digits += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        digits as f64 / total as f64
    }
}

pub fn compute_numeric_grid(words: &[WordBox]) -> f64 {
    let mut lines: HashMap<i64, Vec<i64>> = HashMap::new();
    for w in words {
        if !w.text.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let y_bin = (w.top / ROUTER2_LINE_BIN_PT).floor() as i64;
        let x_bin = (w.x0 / ROUTER2_X0_BIN_PT).floor() as i64;
        lines.entry(y_bin).or_default().push(x_bin);
    }
    let digit_lines = lines.len();
    if digit_lines == 0 {
        return 0.0;
    }
    let mut col_line_counts: HashMap<i64, usize> = HashMap::new();
    for x_bins in lines.values() {
        let mut uniq: Vec<i64> = x_bins.clone();
        uniq.sort_unstable();
        uniq.dedup();
        for x in uniq {
            *col_line_counts.entry(x).or_insert(0) += 1;
        }
    }
    let aligned_lines = lines
        .values()
        .filter(|x_bins| {
            let shared = x_bins
                .iter()
                .filter(|x| col_line_counts.get(x).copied().unwrap_or(0) >= 2)
                .count();
            shared >= ROUTER2_MIN_SHARED_WORDS
        })
        .count();
    aligned_lines as f64 / digit_lines as f64
}

pub fn classify_page(signals: &PageSignals) -> Option<Tier2Reason> {
    if signals.text_chars == 0 || signals.garbled_ratio >= OLD_GARBLED_RATIO {
        return Some(Tier2Reason::Scan);
    }
    let has_covering_image = signals.image_cover >= HIDDEN_IMAGE_COVER_THRESHOLD;
    let hidden_text = has_covering_image
        && signals.visible_chars_after_cover == 0
        && (signals.invisible_text_ratio >= HIDDEN_INVISIBLE_RATIO_THRESHOLD
            || signals.visible_chars_before_cover > 0);
    let old_rule = signals.text_chars < OLD_MIN_TEXT_CHARS
        || signals.garbled_ratio > OLD_GARBLED_RATIO
        || (signals.image_area_ratio > OLD_IMAGE_AREA_RATIO
            && signals.text_chars < OLD_IMAGE_MAX_TEXT_CHARS);
    if old_rule && signals.visible_chars_after_cover == 0 {
        return Some(Tier2Reason::Scan);
    }
    if hidden_text {
        return Some(Tier2Reason::HiddenTextLayer);
    }
    if signals.numeric_grid >= ROUTER2_NUMERIC_GRID_THRESHOLD
        || signals.ruling_lines.saturating_add(signals.rectangles) >= ROUTER2_RULING_RECT_THRESHOLD
    {
        return Some(Tier2Reason::HardTable);
    }
    None
}

pub fn pdfium_unavailable_error(detail: impl Into<String>) -> WeftonError {
    let detail = detail.into();
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!(
            "pdfium renderer unavailable ({detail}) / PDFium 轉圖元件不可用（{detail}）"
        ),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(REASON_PDFIUM_UNAVAILABLE.to_owned()),
        )]),
    }
}

pub trait PageRenderer: Send + Sync {
    fn render_page(&self, pdf: &Path, page: u32, dpi: u32) -> Result<Vec<u8>, WeftonError>;
}

pub fn platform_pdfium_lib_name() -> &'static str {
    if cfg!(windows) {
        PDFIUM_LIB_NAME_WINDOWS
    } else {
        PDFIUM_LIB_NAME_LINUX
    }
}

pub fn detect_pdfium_lib(data_dir: Option<&Path>) -> Option<PathBuf> {
    // Test builds only: the override below names no variable in a
    // release build.
    #[cfg(feature = "test-runtime")]
    if let Some(env_val) = std::env::var_os(PDFIUM_LIB_ENV) {
        let p = PathBuf::from(env_val);
        if p.is_file() {
            return Some(p);
        }
    }
    let lib_name = platform_pdfium_lib_name();
    if let Some(dir) = data_dir {
        let rt_dir = dir.join("runtimes").join("pdfium");
        let direct = rt_dir.join(lib_name);
        if direct.is_file() {
            return Some(direct);
        }
        if let Ok(entries) = std::fs::read_dir(&rt_dir) {
            let mut subdirs: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for sub in subdirs.into_iter().rev() {
                for candidate in [sub.join(lib_name), sub.join("lib").join(lib_name)] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for sys in [
            "/usr/lib/x86_64-linux-gnu/libpdfium.so",
            "/usr/lib/libpdfium.so",
            "/usr/local/lib/libpdfium.so",
        ] {
            let p = Path::new(sys);
            if p.is_file() {
                return Some(p.to_path_buf());
            }
        }
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct PdfiumPageRenderer {
    data_dir: Option<PathBuf>,
    explicit_lib: Option<PathBuf>,
    expected_sha256: Option<String>,
}

impl PdfiumPageRenderer {
    pub fn new(data_dir: Option<PathBuf>) -> Self {
        Self {
            data_dir,
            explicit_lib: None,
            expected_sha256: None,
        }
    }

    pub fn with_library(lib_path: PathBuf) -> Self {
        Self {
            data_dir: None,
            explicit_lib: Some(lib_path),
            expected_sha256: None,
        }
    }

    pub fn with_expected_sha256(mut self, sha256: impl Into<String>) -> Self {
        self.expected_sha256 = Some(sha256.into());
        self
    }
}

fn sha256_file_hex(path: &Path) -> Result<String, std::io::Error> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn read_sidecar_sha256(lib_path: &Path) -> Result<Option<String>, WeftonError> {
    let mut sidecar = lib_path.as_os_str().to_owned();
    sidecar.push(".sha256");
    let invalid = || {
        pdfium_unavailable_error(
            "invalid or unreadable PDFium SHA-256 sidecar / PDFium SHA-256 校驗檔無效或無法讀取"
                .to_owned(),
        )
    };
    match std::fs::symlink_metadata(&sidecar) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= 8192 => {}
        _ => return Err(invalid()),
    }
    let content = std::fs::read_to_string(sidecar).map_err(|_| invalid())?;
    let token = content.split_whitespace().next().ok_or_else(invalid)?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    Ok(Some(token.to_ascii_lowercase()))
}

fn verify_pdfium_sha256(lib_path: &Path, expected_sha256: Option<&str>) -> Result<(), WeftonError> {
    let pin = read_sidecar_sha256(lib_path)?;
    let explicit = expected_sha256.map(|s| s.trim().to_ascii_lowercase());
    let Some(expected) = explicit.as_ref().or(pin.as_ref()) else {
        return Ok(());
    };
    let actual = sha256_file_hex(lib_path).map_err(|e| {
        pdfium_unavailable_error(format!(
            "cannot hash PDFium library {}: {e}",
            lib_path.display()
        ))
    })?;
    if let Some(expected) = [Some(expected), pin.as_ref()]
        .into_iter()
        .flatten()
        .find(|p| *p != &actual)
    {
        return Err(pdfium_unavailable_error(format!(
            "PDFium SHA-256 mismatch for {}: expected {expected}, got {actual}",
            lib_path.display()
        )));
    }
    Ok(())
}

impl PageRenderer for PdfiumPageRenderer {
    fn render_page(&self, pdf: &Path, page: u32, dpi: u32) -> Result<Vec<u8>, WeftonError> {
        use pdfium_render::prelude::{PdfRenderConfig, Pdfium};
        let dpi_u16 = match u16::try_from(dpi) {
            Ok(v) if page > 0 && v > 0 && v <= 4800 => v,
            _ => {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "page must be positive and dpi must be in 1..=4800 / 頁碼必須為正整數且 DPI 必須介於 1..=4800".to_owned(),
                    details: BTreeMap::from([(
                        "reason".to_owned(),
                        JsonValue::String("pdf_render_invalid_arg".to_owned()),
                    )]),
                });
            }
        };
        let lib_path = match &self.explicit_lib {
            Some(p) if p.is_file() => p.clone(),
            Some(p) => {
                return Err(pdfium_unavailable_error(format!(
                    "PDFium native library not found at {}; native runtime binary is not bundled",
                    p.display()
                )));
            }
            None => detect_pdfium_lib(self.data_dir.as_deref()).ok_or_else(|| {
                let hint = self
                    .data_dir
                    .as_ref()
                    .map(|d| format!("{}/runtimes/pdfium/", d.display()))
                    .unwrap_or_else(|| "<data>/runtimes/pdfium/".to_owned());
                // The environment override exists in test builds only,
                // so a release hint must not name it.
                #[cfg(feature = "test-runtime")]
                let searched = format!("{hint} or {PDFIUM_LIB_ENV}");
                #[cfg(not(feature = "test-runtime"))]
                let searched = hint;
                pdfium_unavailable_error(format!(
                    "scanned pages are not read in this version / 這個版本不讀取掃描頁面; no PDFium library ({}) in {searched}",
                    platform_pdfium_lib_name()
                ))
            })?,
        };
        verify_pdfium_sha256(&lib_path, self.expected_sha256.as_deref())?;
        let bindings = Pdfium::bind_to_library(&lib_path).map_err(|e| {
            pdfium_unavailable_error(format!(
                "failed to bind PDFium library {}: {e}",
                lib_path.display()
            ))
        })?;
        let pdfium = Pdfium::new(bindings);
        let doc = pdfium.load_pdf_from_file(pdf, None).map_err(|e| {
            pdfium_unavailable_error(format!("cannot load PDF {}: {e}", pdf.display()))
        })?;
        let index = i32::try_from(page - 1).map_err(|_| {
            pdfium_unavailable_error(format!("page index {page} exceeds PDFium range"))
        })?;
        let pdf_page = doc.pages().get(index).map_err(|e| {
            pdfium_unavailable_error(format!("cannot open page {page} of {}: {e}", pdf.display()))
        })?;
        let scale = f32::from(dpi_u16) / 72.0;
        let target_w = ((pdf_page.width().value * scale).round() as i32).max(1);
        let config = PdfRenderConfig::new().set_target_width(target_w);
        let img = pdf_page
            .render_with_config(&config)
            .map_err(|e| pdfium_unavailable_error(format!("PDFium render failed: {e}")))?
            .as_image()
            .map_err(|e| pdfium_unavailable_error(format!("PDFium bitmap decode failed: {e}")))?;
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png)
            .map_err(|e| pdfium_unavailable_error(format!("PNG encode failed: {e}")))?;
        Ok(png.into_inner())
    }
}

/// Whether the renderer that would draw a scanned page loads now.
pub fn pdfium_loads(data_dir: &Path) -> Result<(), String> {
    use pdfium_render::prelude::Pdfium;
    let path = detect_pdfium_lib(Some(data_dir))
        .ok_or_else(|| format!("{} is not here", platform_pdfium_lib_name()))?;
    Pdfium::bind_to_library(&path)
        .map(drop)
        .map_err(|error| format!("{} does not load: {error}", path.display()))
}

pub fn render_page(pdf: &Path, page: u32, dpi: u32) -> Result<Vec<u8>, WeftonError> {
    PdfiumPageRenderer::new(None).render_page(pdf, page, dpi)
}

pub fn render_page_with_data_dir(
    data_dir: &Path,
    pdf: &Path,
    page: u32,
    dpi: u32,
) -> Result<Vec<u8>, WeftonError> {
    PdfiumPageRenderer::new(Some(data_dir.to_path_buf())).render_page(pdf, page, dpi)
}

#[cfg(feature = "pdf")]
pub fn extract_page_signals(
    doc: &mut pdf_oxide::document::PdfDocument,
    page_index: usize,
    extracted_text: &str,
) -> PageSignals {
    use pdf_oxide::content::{Operator, TextElement, parse_content_stream};

    let (text_chars, garbled_ratio) = compute_garbled_ratio(extracted_text);
    let digit_ratio = compute_digit_ratio(extracted_text);

    let (page_w, page_h) = doc
        .get_page_media_box(page_index)
        .map(|(x0, y0, x1, y1)| {
            (
                (x1 - x0).abs().max(1.0) as f64,
                (y1 - y0).abs().max(1.0) as f64,
            )
        })
        .unwrap_or((612.0, 792.0));
    let page_area = (page_w * page_h).max(1.0);

    let mut image_area_sum = 0.0f64;
    let mut max_image_cover = 0.0f64;
    let mut render_mode: u8 = 0;
    let mut saw_cover_image = false;
    let mut invisible_chars = 0usize;
    let mut visible_before = 0usize;
    let mut visible_after = 0usize;
    let mut stream_rects = 0usize;
    let mut stream_lines = 0usize;

    if let Ok(content) = doc.get_page_content_data(page_index)
        && let Ok(ops) = parse_content_stream(&content)
    {
        let mut gstate_stack: Vec<([f64; 6], u8)> = vec![([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0)];
        let mul = |m1: [f64; 6], m2: [f64; 6]| -> [f64; 6] {
            [
                m1[0] * m2[0] + m1[2] * m2[1],
                m1[1] * m2[0] + m1[3] * m2[1],
                m1[0] * m2[2] + m1[2] * m2[3],
                m1[1] * m2[2] + m1[3] * m2[3],
                m1[0] * m2[4] + m1[2] * m2[5] + m1[4],
                m1[1] * m2[4] + m1[3] * m2[5] + m1[5],
            ]
        };
        let count_non_ws =
            |bytes: &[u8]| -> usize { bytes.iter().filter(|b| !b.is_ascii_whitespace()).count() };
        for op in ops {
            match op {
                Operator::SaveState => {
                    let top = *gstate_stack
                        .last()
                        .unwrap_or(&([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], render_mode));
                    gstate_stack.push((top.0, render_mode));
                }
                Operator::RestoreState => {
                    if gstate_stack.len() > 1 {
                        gstate_stack.pop();
                        if let Some(&(_, restored_tr)) = gstate_stack.last() {
                            render_mode = restored_tr;
                        }
                    }
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    if let Some((cur, _)) = gstate_stack.last_mut() {
                        *cur = mul(
                            *cur,
                            [
                                f64::from(a),
                                f64::from(b),
                                f64::from(c),
                                f64::from(d),
                                f64::from(e),
                                f64::from(f),
                            ],
                        );
                    }
                }
                Operator::Tr { render } => {
                    render_mode = render;
                    if let Some((_, cur_tr)) = gstate_stack.last_mut() {
                        *cur_tr = render;
                    }
                }
                Operator::Do { .. } => {
                    let cur = gstate_stack
                        .last()
                        .map(|&(m, _)| m)
                        .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                    let area = (cur[0] * cur[3] - cur[1] * cur[2]).abs();
                    let ratio = (area / page_area).clamp(0.0, 1.0);
                    image_area_sum += ratio;
                    if ratio > max_image_cover {
                        max_image_cover = ratio;
                    }
                    if ratio >= HIDDEN_IMAGE_COVER_THRESHOLD {
                        saw_cover_image = true;
                    }
                }
                Operator::Tj { text }
                | Operator::Quote { text }
                | Operator::DoubleQuote { text, .. } => {
                    let n = count_non_ws(&text);
                    if render_mode == 3 {
                        invisible_chars += n;
                    } else if saw_cover_image {
                        visible_after += n;
                    } else {
                        visible_before += n;
                    }
                }
                Operator::TJ { array } => {
                    let mut n = 0usize;
                    for elem in array {
                        if let TextElement::String(s) = elem {
                            n += count_non_ws(&s);
                        }
                    }
                    if render_mode == 3 {
                        invisible_chars += n;
                    } else if saw_cover_image {
                        visible_after += n;
                    } else {
                        visible_before += n;
                    }
                }
                Operator::Rectangle { .. } => stream_rects += 1,
                Operator::LineTo { .. } => stream_lines += 1,
                _ => {}
            }
        }
    }

    let api_lines = doc.extract_lines(page_index).map(|v| v.len()).unwrap_or(0);
    let api_rects = doc.extract_rects(page_index).map(|v| v.len()).unwrap_or(0);
    let ruling_lines = api_lines.max(stream_lines);
    let rectangles = api_rects.max(stream_rects);

    let total_stream_chars = invisible_chars + visible_before + visible_after;
    let invisible_text_ratio = if total_stream_chars == 0 {
        0.0
    } else {
        invisible_chars as f64 / total_stream_chars as f64
    };

    let word_boxes: Vec<WordBox> = doc
        .extract_words(page_index)
        .unwrap_or_default()
        .into_iter()
        .map(|w| WordBox {
            text: w.text,
            x0: f64::from(w.bbox.x),
            top: f64::from(w.bbox.y),
        })
        .collect();
    let numeric_grid = compute_numeric_grid(&word_boxes);

    PageSignals {
        text_chars,
        garbled_ratio,
        image_area_ratio: image_area_sum.clamp(0.0, 1.0),
        image_cover: max_image_cover,
        invisible_text_ratio,
        visible_chars_before_cover: visible_before,
        visible_chars_after_cover: visible_after,
        ruling_lines,
        rectangles,
        numeric_grid,
        digit_ratio,
    }
}

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};
use std::collections::BTreeMap;
use std::io::Cursor;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn err(msg: impl Into<String>) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: msg.into(),
        details: BTreeMap::new(),
    }
}

pub fn build_mosaic_png(tile_pngs: &[Vec<u8>], long_side: u32) -> Result<Vec<u8>, WeftonError> {
    if tile_pngs.is_empty() {
        return Err(err("cannot build mosaic from zero tiles"));
    }
    let decoded: Vec<DynamicImage> = tile_pngs
        .iter()
        .map(|bytes| {
            image::load_from_memory_with_format(bytes, ImageFormat::Png)
                .map_err(|e| err(format!("invalid tile PNG: {e}")))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let count = decoded.len() as u32;
    let cols = (f64::from(count).sqrt().ceil() as u32).max(1);
    let rows = count.div_ceil(cols);

    let max_tw = decoded.iter().map(|i| i.width()).max().unwrap_or(1).max(1);
    let max_th = decoded.iter().map(|i| i.height()).max().unwrap_or(1).max(1);

    let raw_w = cols.saturating_mul(max_tw).max(1);
    let raw_h = rows.saturating_mul(max_th).max(1);
    let raw_long = raw_w.max(raw_h);
    let scale = if raw_long > long_side && long_side > 0 {
        f64::from(long_side) / f64::from(raw_long)
    } else {
        1.0
    };
    let tile_w = ((f64::from(max_tw) * scale).floor() as u32).max(1);
    let tile_h = ((f64::from(max_th) * scale).floor() as u32).max(1);
    let canvas_w = cols.saturating_mul(tile_w).max(1);
    let canvas_h = rows.saturating_mul(tile_h).max(1);

    let mut canvas = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([255, 255, 255, 255]));
    for (idx, img) in decoded.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;
        let resized = img.resize(tile_w, tile_h, FilterType::Triangle);
        let ox = col * tile_w;
        let oy = row * tile_h;
        for y in 0..resized.height().min(tile_h) {
            for x in 0..resized.width().min(tile_w) {
                canvas.put_pixel(ox + x, oy + y, resized.get_pixel(x, y));
            }
        }
    }

    let mut out = Vec::new();
    DynamicImage::ImageRgba8(canvas)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| err(format!("encode mosaic PNG: {e}")))?;
    Ok(out)
}

pub fn build_mosaic_prompt(tile_count: usize, is_table: bool) -> String {
    let extra = if is_table {
        "Preserve every table as a Markdown pipe table with exact row labels, headers, and numeric values."
    } else {
        "Transcribe all visible text as clean Markdown. If a tile is completely unreadable, output only [?]."
    };
    format!(
        "Read all {tile_count} numbered tiles in reading order. \
         For each tile n in 1..={tile_count}, output a header line `=== tile n ===` followed by the Markdown content. \
         {extra}"
    )
}

pub fn parse_tile_reply(reply: &str) -> BTreeMap<usize, String> {
    let mut tiles: BTreeMap<usize, String> = BTreeMap::new();
    let mut current: Option<usize> = None;
    let mut buf = String::new();
    for line in reply.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("=== tile ")
            && let Some(num_str) = rest.strip_suffix(" ===")
            && let Ok(n) = num_str.trim().parse::<usize>()
        {
            if let Some(prev) = current.take() {
                tiles.insert(prev, buf.trim().to_owned());
                buf.clear();
            }
            current = Some(n);
            continue;
        }
        if current.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(prev) = current {
        tiles.insert(prev, buf.trim().to_owned());
    }
    tiles
}

pub fn is_unreadable_only(text: &str) -> bool {
    text.trim() == "[?]"
}

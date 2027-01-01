use super::*;

/// Scale that fits `width` by `height` inside 1280 by 800, never above 1.
pub fn fit_scale(width: f64, height: f64) -> f64 {
    if width <= 0.0 || height <= 0.0 {
        return 1.0;
    }
    (1280.0 / width).min(800.0 / height).min(1.0)
}

/// Dimensions of a JPEG from its start-of-frame segment, when parseable.
pub fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2;
    while index + 4 <= bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        let marker = bytes[index + 1];
        if marker == 0xD8 || marker == 0xD9 || (0xD0..=0xD7).contains(&marker) {
            index += 2;
            continue;
        }
        let length = u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]) as usize;
        if length < 2 || index + 2 + length > bytes.len() {
            return None;
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && length >= 7 {
            let height = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]) as u32;
            return Some((width, height));
        }
        index += 2 + length;
    }
    None
}

/// Save a JPEG screenshot of at most 1280 by 800 and return its path.
/// A full-page capture is scaled at capture time so the written file
/// never exceeds the cap, and the result is checked before writing.
pub fn shot(data_dir: &Path, space: &str, full: bool) -> Result<PathBuf, WeftonError> {
    let running = ensure_existing(data_dir, space, None)?;
    let mut page = connect(&running)?;
    let session = page.session.clone();
    let clip;
    let bytes = {
        let mut params = if crate::browser_embedded::embedded() {
            serde_json::json!({"format": "png"})
        } else {
            serde_json::json!({"format": "jpeg", "quality": 80})
        };
        if full {
            let metrics = page.client.eval_fn_string(
                &session,
                "() => JSON.stringify({w: Math.max(document.documentElement.scrollWidth, document.body ? document.body.scrollWidth : 0), h: Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0)})",
            )?;
            let metrics: serde_json::Value = serde_json::from_str(&metrics).map_err(engine_err)?;
            let width = metrics.get("w").and_then(|v| v.as_f64()).unwrap_or(1280.0);
            let height = metrics.get("h").and_then(|v| v.as_f64()).unwrap_or(800.0);
            params["captureBeyondViewport"] = serde_json::json!(true);
            params["clip"] = serde_json::json!({
                "x": 0.0, "y": 0.0, "width": width, "height": height,
                "scale": fit_scale(width, height),
            });
        }
        clip = params["clip"].clone();
        let shot = page
            .client
            .call("Page.captureScreenshot", params, Some(&session))?;
        let data = shot
            .get("data")
            .and_then(|value| value.as_str())
            .ok_or_else(|| engine_err("screenshot returned no data"))?;
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(engine_err)?
    };
    if let Some((width, height)) = jpeg_dimensions(&bytes)
        && (width > 1280 || height > 800)
    {
        return Err(err(
            ErrorCode::IoError,
            "The screenshot exceeded the size limit; it was not saved.",
            "截圖超出大小上限，未儲存。",
            "engine_unavailable",
        ));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default();
    // Written beneath the space root with no link followed: the guest
    // can write `shots`, so a planted link is refused, never followed.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let path = crate::web_fetch::write_space_file(
        &pin,
        &running.lay.root,
        "shots",
        &format!(
            "shot-{stamp}.{}",
            if bytes.starts_with(b"\x89PNG") {
                "png"
            } else {
                "jpg"
            }
        ),
        &bytes,
    )?;
    page.client
        .eval_void(&session, &format!("document.__weftonShot = {clip}"))?;
    let _ = touch_session(&running.lay, serde_json::json!({}));
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_screenshot_fit_and_dimensions() {
        assert_eq!(fit_scale(2560.0, 1600.0), 0.5);
        assert_eq!(fit_scale(800.0, 600.0), 1.0);
        assert!((fit_scale(4000.0, 1000.0) * 4000.0 - 1280.0).abs() < 1.0);
        // Minimal JPEG: SOI, one APP0 segment, then SOF0 at 2560x1600.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend([0_u8; 14]);
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x06, 0x40, 0x0A, 0x00]);
        jpeg.extend([0_u8; 10]);
        assert_eq!(jpeg_dimensions(&jpeg), Some((2560, 1600)));
        assert_eq!(jpeg_dimensions(b"not a jpeg"), None);
    }
}

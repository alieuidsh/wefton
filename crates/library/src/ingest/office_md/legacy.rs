use super::super::office::{
    CODE_CORRUPT, CODE_PANIC, CODE_TIMEOUT, Format, MAX_TEXT_BYTES, Section,
};
use std::io::Cursor;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn extract_legacy_binary(
    bytes: &[u8],
    format: Format,
    deadline: Instant,
) -> Result<Vec<Section>, &'static str> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining == Duration::ZERO {
        return Err(CODE_TIMEOUT);
    }
    let owned = bytes.to_vec();
    let doc_format = match format {
        Format::Doc => office_oxide::DocumentFormat::Doc,
        Format::Xls => office_oxide::DocumentFormat::Xls,
        Format::Ppt => office_oxide::DocumentFormat::Ppt,
        _ => return Err(CODE_CORRUPT),
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            office_oxide::Document::from_reader(Cursor::new(owned), doc_format).map(|doc| {
                let md = doc.to_markdown();
                let plain = doc.plain_text();
                if md.trim().is_empty() { plain } else { md }
            })
        }));
        let res = match parsed {
            Ok(Ok(t)) => Ok(t),
            Ok(Err(_)) => Err(CODE_CORRUPT),
            Err(_) => Err(CODE_PANIC),
        };
        let _ = tx.send(res);
    });
    let text = match rx.recv_timeout(remaining) {
        Ok(res) => res?,
        Err(mpsc::RecvTimeoutError::Timeout) => return Err(CODE_TIMEOUT),
        Err(mpsc::RecvTimeoutError::Disconnected) => return Err(CODE_PANIC),
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let capped = truncate_utf8(trimmed, MAX_TEXT_BYTES);
    Ok(vec![Section {
        heading: format.label().to_owned(),
        text: capped.to_owned(),
    }])
}

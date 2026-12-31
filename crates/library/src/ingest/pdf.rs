use super::pdf_detect::{Tier2Reason, classify_page, extract_page_signals};
use pdf_oxide::{converters::ConversionOptions, document::PdfDocument};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) struct Page {
    pub number: usize,
    pub text: String,
    pub tier2_reason: Option<Tier2Reason>,
}
pub(super) struct Extracted {
    pub pages: Vec<Page>,
    pub skipped: Vec<String>,
    pub complete: bool,
}
enum Event {
    Starting(usize),
    Page(Page),
    Skipped(String),
    Done,
}

pub(super) fn extract(bytes: Vec<u8>, timeout: Duration) -> Extracted {
    let fault_timeout = cfg!(test) && bytes.ends_with(b"%test-timeout");
    let timeout = if fault_timeout {
        Duration::from_secs(3600)
    } else {
        timeout
    };
    let deadline = Instant::now() + timeout;
    let (send, recv) = mpsc::channel();
    std::thread::spawn(move || {
        let sender = send.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            if bytes.ends_with(b"%test-timeout") || bytes.ends_with(b"%test-panic") {
                let _ = send.send(Event::Page(Page {
                    number: 1,
                    text: "completed page".into(),
                    tier2_reason: None,
                }));
                let _ = send.send(Event::Starting(2));
                if bytes.ends_with(b"%test-panic") {
                    panic!("injected parser panic");
                }
                std::thread::sleep(Duration::from_millis(250));
                return;
            }
            let mut doc = match PdfDocument::from_bytes(bytes) {
                Ok(doc) => doc,
                Err(pdf_oxide::error::Error::EncryptedPdf) => {
                    let _ = send.send(Event::Skipped("encrypted".into()));
                    return;
                }
                Err(e) => {
                    let _ = send.send(Event::Skipped(format!("parser error: {e}")));
                    return;
                }
            };
            if doc.is_encrypted() {
                let _ = send.send(Event::Skipped("encrypted".into()));
                return;
            }
            let count = match doc.page_count() {
                Ok(count) => count,
                Err(e) => {
                    let _ = send.send(Event::Skipped(format!("parser error: {e}")));
                    return;
                }
            };
            for page in 0..count {
                if send.send(Event::Starting(page + 1)).is_err() {
                    return;
                }
                match doc.extract_text(page).and_then(|raw_text| {
                    let signals = extract_page_signals(&mut doc, page, &raw_text);
                    let reason = classify_page(&signals);
                    let md = if raw_text.trim().is_empty() {
                        String::new()
                    } else {
                        doc.to_markdown(page, &ConversionOptions::default())?
                    };
                    Ok((md, reason))
                }) {
                    Ok((text, tier2_reason)) => {
                        if send
                            .send(Event::Page(Page {
                                number: page + 1,
                                text,
                                tier2_reason,
                            }))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        if send
                            .send(Event::Skipped(format!(
                                "page {}: parser error: {e}",
                                page + 1
                            )))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        }));
        if result.is_err() {
            let _ = sender.send(Event::Skipped("parser panic".into()));
        }
        let _ = sender.send(Event::Done);
    });
    let mut result = Extracted {
        pages: Vec::new(),
        skipped: Vec::new(),
        complete: false,
    };
    let mut current = 1;
    loop {
        if Instant::now() >= deadline {
            result.skipped.push(format!("timeout:page>={current}"));
            break;
        }
        match recv.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Starting(page)) => {
                current = page;
                if fault_timeout && page == 2 {
                    result.skipped.push(format!("timeout:page>={current}"));
                    break;
                }
            }
            Ok(Event::Page(page)) => {
                current = page.number + 1;
                result.pages.push(page);
            }
            Ok(Event::Skipped(reason)) => result.skipped.push(reason),
            Ok(Event::Done) => {
                result.complete = true;
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                result.skipped.push(format!("timeout:page>={}", current));
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                result.skipped.push("parser disconnected".into());
                break;
            }
        }
    }
    result
}

#[cfg(test)]
#[path = "../../tests/support/pdf_faults.rs"]
mod tests;

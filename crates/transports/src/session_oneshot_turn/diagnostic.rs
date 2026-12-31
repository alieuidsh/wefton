use wefton_foundation::runtime_diag::{error_line, strip_ansi};

/// Track complete lines before the capture window rolls over. Never expose
/// an oversized fragment which might split a value that needs masking.
#[derive(Default)]
pub(super) struct FirstError {
    pending: Vec<u8>,
    oversized: bool,
    first: Option<String>,
    error: Option<String>,
}

impl FirstError {
    pub(super) fn observe(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.error.is_some() {
                break;
            }
            self.oversized |= self.pending.len() + part.len() > 16 * 1024;
            if !self.oversized {
                self.pending.extend_from_slice(part);
            }
            if part.ends_with(b"\n") {
                self.finish_line();
            }
        }
    }

    fn finish_line(&mut self) {
        if !self.oversized && !self.pending.is_empty() {
            let clean = strip_ansi(&String::from_utf8_lossy(&self.pending));
            let line = clean.trim();
            if error_line(line) {
                self.error = Some(line.into());
            } else if self.first.is_none() && !line.is_empty() {
                self.first = Some(line.into());
            }
        }
        self.pending.clear();
        self.oversized = false;
    }

    pub(super) fn prepend(&mut self, tail: &mut String) {
        self.finish_line();
        if let Some(line) = self.error.as_ref().or(self.first.as_ref())
            && !tail.lines().any(|s| s.trim() == line)
        {
            tail.insert_str(0, &format!("{line}\n"));
        }
    }
}

/// The caller has scrubbed the entire diagnostic, including the early line.
pub(super) fn bounded(text: &str) -> String {
    const LIMIT: usize = 2048;
    if text.len() <= LIMIT {
        return text.into();
    }
    let mut head = String::new();
    if let Some(line) = text
        .lines()
        .find(|line| error_line(line))
        .or_else(|| text.split_once('\n').map(|(line, _)| line))
    {
        head.push_str(&line[..line.floor_char_boundary(768.min(line.len()))]);
        head.push_str("\n…\n");
    }
    head.push_str(&text[text.ceil_char_boundary(text.len() + head.len() - LIMIT)..]);
    head
}

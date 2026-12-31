//! Compact stdout for text commands inside a turn or by host opt-in.
//! The full, already redacted stream stays in a private temporary file.

use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;

const INLINE_BYTES: usize = 8 * 1024;
const PREVIEW_BYTES: usize = 1024;

thread_local! {
    static SHORTENED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Forget any earlier shortening on this thread, before a command
/// whose caller must know whether its own output was shortened.
pub fn reset_shortened() {
    SHORTENED.with(|flag| flag.set(false));
}

/// Whether the compacting writer on this thread has shortened or
/// spilled output since the last [`reset_shortened`]: such output was
/// not shown whole, so nothing in it may be treated as delivered.
pub fn output_shortened() -> bool {
    SHORTENED.with(|flag| flag.get())
}

fn note_shortened() {
    SHORTENED.with(|flag| flag.set(true));
}

pub fn text_reply(args: &[String]) -> bool {
    !args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--json" | "--raw" | "--brief-raw"))
}

/// Both the preview and the spill file receive redacted bytes.
pub fn stdout(enabled: bool) -> impl Write {
    wefton_foundation::redact::RedactingWriter::new(Output::new(io::stdout(), enabled))
}

pub fn write_reply(args: &[String], bytes: &[u8]) -> io::Result<()> {
    let mut clean = stdout(text_reply(args));
    clean.write_all(bytes)?;
    clean.flush()
}

struct Output<W: Write> {
    out: W,
    temp: Option<PathBuf>,
    preview: Vec<u8>,
    spill: Option<tempfile::NamedTempFile>,
    written: u64,
}

impl<W: Write> Output<W> {
    fn new(out: W, enabled: bool) -> Self {
        Self {
            out,
            #[cfg(target_os = "linux")]
            temp: enabled.then(|| PathBuf::from("/tmp")),
            #[cfg(not(target_os = "linux"))]
            temp: enabled.then(std::env::temp_dir),
            preview: Vec::new(),
            spill: None,
            written: 0,
        }
    }

    fn replay(&mut self, file: &mut tempfile::NamedTempFile) -> io::Result<()> {
        file.rewind()?;
        io::copy(&mut file.take(self.written), &mut self.out)?;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.temp = None;
        if let Some(mut file) = self.spill.take() {
            if file.as_file().sync_all().is_err() {
                self.preview.clear();
                self.replay(&mut file)?;
                return self.out.flush();
            }
            let bytes = self.written;
            match file.keep() {
                Ok((_, path)) => {
                    note_shortened();
                    writeln!(self.out, "Full output: {} ({bytes} bytes)", path.display())?;
                    let preview = &self.preview[..self.preview.len().min(PREVIEW_BYTES)];
                    writeln!(self.out, "Preview:\n{}", String::from_utf8_lossy(preview))?;
                }
                Err(mut error) => self.replay(&mut error.file)?,
            }
        } else {
            self.out.write_all(&self.preview)?;
        }
        self.preview.clear();
        self.out.flush()
    }
}

impl<W: Write> Write for Output<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(temp) = self.temp.as_ref() else {
            return self.out.write(bytes);
        };
        if self.spill.is_none() && self.preview.len().saturating_add(bytes.len()) <= INLINE_BYTES {
            self.preview.extend_from_slice(bytes);
            return Ok(bytes.len());
        }
        if self.spill.is_none() {
            let file = tempfile::Builder::new()
                .prefix("wefton-output-")
                .tempfile_in(temp);
            self.spill = file.ok().and_then(|mut file| {
                file.write_all(&self.preview).ok()?;
                Some(file)
            });
            if self.spill.is_none() {
                self.finish()?;
                return self.out.write(bytes);
            }
            self.written = self.preview.len() as u64;
        }
        let Some(mut file) = self.spill.take() else {
            return self.out.write(bytes);
        };
        match file.write(bytes) {
            Ok(written) => {
                self.written += written as u64;
                let room = PREVIEW_BYTES.saturating_sub(self.preview.len());
                self.preview.extend_from_slice(&bytes[..written.min(room)]);
                self.spill = Some(file);
                Ok(written)
            }
            Err(_) => {
                // All earlier writes are still available on the open
                // descriptor. Pass those and the unwritten bytes through.
                self.temp = None;
                self.preview.clear();
                self.replay(&mut file)?;
                self.out.write(bytes)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.spill.is_some() || !self.preview.is_empty() {
            return self.finish();
        }
        self.out.flush()
    }
}

impl<W: Write> Drop for Output<W> {
    fn drop(&mut self) {
        if self.temp.is_some() {
            let _ = self.finish();
        }
    }
}

#[cfg(test)]
mod shortened_tests {
    use super::*;

    #[test]
    fn spilled_output_reports_shortened() {
        reset_shortened();
        let mut out = Output::new(Vec::new(), true);
        out.write_all(&vec![b'x'; INLINE_BYTES + 1]).unwrap();
        out.flush().unwrap();
        assert!(output_shortened(), "a spill must report shortened");
        let shown = String::from_utf8_lossy(&out.out).into_owned();
        if let Some(path) = shown
            .lines()
            .find_map(|line| line.strip_prefix("Full output: "))
        {
            let _ = std::fs::remove_file(path.split(" (").next().unwrap_or(""));
        }
        reset_shortened();
        assert!(!output_shortened());
    }
}

//! What a person or an agent is told around a command: the next useful command for a person at
//! the terminal, and one JSON object on stdout for a refused `--json` call.
use std::io::Write;
use wefton::refusal_shape::{code_of, refusal};

/// A writer that records whether anything went through it, and keeps a bounded copy.
pub(crate) struct Tracked<W> {
    inner: W,
    pub(crate) copy: Vec<u8>,
    strict_pipe: bool,
}

const COPY_LIMIT: usize = 8192;

impl<W: Write> Tracked<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            copy: Vec::new(),
            strict_pipe: false,
        }
    }

    /// A delivery command (`wait`): a reader that went away means the
    /// output was not delivered, so a broken pipe stays an error.
    pub(crate) fn strict_pipe(mut self) -> Self {
        self.strict_pipe = true;
        self
    }
}

impl<W: Write> Write for Tracked<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // A reader that went away (`| head`) is not a command failure: every
        // command writes through here, so a broken pipe ends quietly (T18).
        let written = match self.inner.write(buf) {
            Ok(written) => written,
            Err(error) if !self.strict_pipe && error.kind() == std::io::ErrorKind::BrokenPipe => {
                buf.len()
            }
            Err(error) => return Err(error),
        };
        let room = COPY_LIMIT.saturating_sub(self.copy.len());
        self.copy.extend_from_slice(&buf[..written.min(room)]);
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self.inner.flush() {
            Ok(()) => Ok(()),
            Err(error) if !self.strict_pipe && error.kind() == std::io::ErrorKind::BrokenPipe => {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// A recipe for next time. Keep these separate from the next command
/// for this task, so following a next command never repeats an effect.
fn batch_example(argv: &[String]) -> Option<&'static str> {
    if argv
        .iter()
        .any(|arg| matches!(arg.as_str(), "--json" | "--help" | "-h" | "--example"))
    {
        return None;
    }
    match (argv.first()?.as_str(), argv.get(1)?.as_str()) {
        ("task", "create") => {
            Some("task create --brief-file brief.md\nagent ask --agent worker1 --task @1.taskId")
        }
        ("agent", "ask") => Some("agent ask --agent worker1 --task task-7\nwait --timeout 30"),
        ("review", "assign") => {
            Some("review assign --task task-7 --reviewer reviewer1\nwait --timeout 30")
        }
        _ => None,
    }
}

/// Writes batch examples on successful text calls. No terminal next-line:
/// the status/doctor/setup screens already print their own next step with
/// the data directory, and a bare duplicate would contradict them.
pub(crate) fn hint(argv: &[String], succeeded: bool) {
    let mut stderr = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
    if succeeded && let Some(pair) = batch_example(argv) {
        let _ = writeln!(
            stderr,
            "Next time, with project and actor set / 下次設定專案與身分後可用\nwefton batch - <<'END'\n{pair}\nEND"
        );
    }
}

/// One JSON object for a `--json` call that was refused without writing anything to stdout.
pub(crate) fn json_refusal(
    argv: &[String],
    exit: u8,
    stdout_written: bool,
    error_text: &[u8],
) -> Option<String> {
    // `batch` answers in JSON Lines, so a refusal of the whole file is one line too.
    if exit == 0 || stdout_written || !argv.iter().any(|arg| arg == "--json") {
        return None;
    }
    let text = String::from_utf8_lossy(error_text);
    let text = text.trim();
    let text = text.strip_prefix("error: ").unwrap_or(text);
    // task and dispatch commands already print a JSON refusal on stderr.
    let (message, given) = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => (
            value["message"].as_str().unwrap_or(text).to_owned(),
            value["reason"].as_str().map(str::to_owned),
        ),
        Err(_) => (text.to_owned(), None),
    };
    let reason = given.or_else(|| {
        let after = message.split_once("(reason=")?.1;
        let end = after.find([' ', ')'])?;
        Some(after[..end].to_owned())
    });
    let reason = reason.unwrap_or_else(|| code_of(exit).to_owned());
    Some(refusal(exit, &reason, &message, serde_json::json!({})).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BrokenPipe;

    impl Write for BrokenPipe {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = buf;
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
    }

    #[test]
    fn broken_output_pipe_ends_quietly() {
        // T18: `wefton runner status | head` must not fail with Broken pipe.
        let mut out = Tracked::new(BrokenPipe);
        writeln!(out, "tasks: 1 open").unwrap();
        out.flush().unwrap();
    }

    #[test]
    fn other_output_errors_still_fail() {
        struct Denied;

        impl Write for Denied {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let _ = buf;
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut out = Tracked::new(Denied);
        assert!(writeln!(out, "tasks: 1 open").is_err());
    }

    fn argv(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_refused_json_call_becomes_one_object() {
        let line = argv("runner status --json");
        let error = "error: no such thing (reason=x_missing) / 沒有這個東西\n".as_bytes();
        let value: serde_json::Value =
            serde_json::from_str(&json_refusal(&line, 1, false, error).unwrap()).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["code"], "failed");
        assert_eq!(value["reason"], "x_missing");
        assert_eq!(value["messageZh"], "沒有這個東西");
        assert!(json_refusal(&line, 0, false, error).is_none());
        assert!(json_refusal(&line, 1, true, error).is_none());
        assert!(json_refusal(&argv("runner status"), 1, false, error).is_none());
    }
}

#[cfg(test)]
mod output_lock_rule {
    /// A lock on standard output or error that lives past one write stops every
    /// other thread's line for as long as it is held.
    #[test]
    fn product_code_holds_no_lock_on_standard_output_past_one_write() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut folders = vec![crates];
        let mut held = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    if !["tests", "bin", "target"].contains(&name.as_str()) {
                        folders.push(path);
                    }
                } else if name.ends_with(".rs") && !name.contains("tests") {
                    let source: String = std::fs::read_to_string(&path)
                        .unwrap()
                        .split_whitespace()
                        .collect();
                    for stream in ["stdout()", "stderr()"] {
                        let lock = [stream, ".lock()"].concat();
                        if source
                            .match_indices(&lock)
                            .any(|(at, _)| !source[at + lock.len()..].starts_with(".write"))
                        {
                            held.push(path.display().to_string());
                        }
                    }
                }
            }
        }
        assert!(held.is_empty(), "locked past one write: {held:?}");
    }
}

//! The one writer for text a person or another program reads: every line goes
//! through [`scrub_secrets`](super::scrub_secrets) before it leaves.

use std::io::Write;

/// A line longer than this is dropped with a note, never written unchecked.
const LINE_MAX: usize = 16 * 1024 * 1024;
const DROPPED: &str =
    "[output dropped: too large to check for secrets / 輸出過大，無法檢查機密，已丟棄]\n";

pub struct RedactingWriter<W: Write> {
    inner: W,
    pending: Vec<u8>,
    dropping: bool,
}

impl<W: Write> RedactingWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            pending: Vec::new(),
            dropping: false,
        }
    }

    fn release(&mut self, end: usize) -> std::io::Result<()> {
        let chunk: Vec<u8> = self.pending.drain(..end).collect();
        self.inner.write_all(&scrub_bytes(&chunk))
    }
}

/// One checked line to the error output; see [`eprintln_clean`](crate::eprintln_clean).
pub fn eprint_line(text: std::fmt::Arguments<'_>) {
    let _ = writeln!(RedactingWriter::new(std::io::stderr()), "{text}");
}

/// The same for standard output.
pub fn print_line(text: std::fmt::Arguments<'_>) {
    let _ = writeln!(RedactingWriter::new(std::io::stdout()), "{text}");
}

/// `eprintln!` with secrets masked.
#[macro_export]
macro_rules! eprintln_clean {
    ($($text:tt)*) => {
        $crate::redact::eprint_line(::std::format_args!($($text)*))
    };
}

/// `println!` with secrets masked.
#[macro_export]
macro_rules! println_clean {
    ($($text:tt)*) => {
        $crate::redact::print_line(::std::format_args!($($text)*))
    };
}

/// Options whose value is free text that a command saves.
const TEXT_FLAGS: [&str; 8] = [
    "--summary",
    "--reason",
    "--artifact",
    "--task-text",
    "--task-title",
    "--text",
    "--body",
    "--waive-review",
];

/// Command words as they may be stored: a secret inside the free text of an
/// option is masked before any command reads it. Ids, names and paths are left
/// as typed, so a command still checks and refuses what was really given.
pub fn scrub_args(args: &[String]) -> Vec<String> {
    let held = super::held_value_registry();
    let mut text_follows = false;
    args.iter()
        .map(|arg| {
            let free = std::mem::replace(&mut text_follows, TEXT_FLAGS.contains(&arg.as_str()));
            let joined = arg
                .split_once('=')
                .is_some_and(|(flag, _)| TEXT_FLAGS.contains(&flag));
            if free || joined {
                super::scrub_secrets(arg, &held)
            } else {
                arg.clone()
            }
        })
        .collect()
}

/// `bytes` with secrets masked; the bytes themselves when there is none.
pub fn scrub_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let text = String::from_utf8_lossy(bytes);
    let clean = super::scrub_secrets(&text, &super::held_value_registry());
    if clean == text {
        bytes.into()
    } else {
        clean.into_bytes().into()
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut rest = bytes;
        if self.dropping {
            let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
                return Ok(bytes.len());
            };
            rest = &rest[end + 1..];
            self.dropping = false;
        }
        self.pending.extend_from_slice(rest);
        if let Some(end) = self.pending.iter().rposition(|byte| *byte == b'\n') {
            self.release(end + 1)?;
        }
        if self.pending.len() > LINE_MAX {
            self.pending.clear();
            self.dropping = true;
            self.inner.write_all(DROPPED.as_bytes())?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let end = self.pending.len();
        if end > 0 {
            self.release(end)?;
        }
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(chunks: &[&str]) -> String {
        let mut out = Vec::new();
        {
            let mut writer = RedactingWriter::new(&mut out);
            for chunk in chunks {
                writer.write_all(chunk.as_bytes()).unwrap();
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_secret_split_over_two_writes_is_masked_and_normal_text_is_unchanged() {
        let key = ["sk-", "ant-api03-0000000000000000000000000000"].concat();
        let (head, tail) = key.split_at(9);
        let text = written(&["before ", head, tail, " after\nplain line\n"]);
        assert!(!text.contains(&key), "{text}");
        assert_eq!(
            written(&["no secret here\n", "tail"]),
            "no secret here\ntail"
        );
    }

    #[test]
    fn a_remembered_value_is_masked_everywhere() {
        crate::redact::remember_secret("made-up-value-8c1f");
        assert!(!written(&["x made-up-value-8c1f y\n"]).contains("made-up-value"));
    }

    #[test]
    fn the_exempt_word_boundary_is_exact_and_lowercase() {
        // Task-accepted design: an exempt word right after a key keeps the
        // match readable (`password: not set`); only the exact lowercase
        // word is exempt, so near-misses still mask.
        assert_eq!(written(&["password: not set\n"]), "password: not set\n");
        for (input, kept) in [
            ("password: notary public\n", "notary"),
            ("password: Not set\n", "Not"),
            ("password: NOT set\n", "NOT"),
        ] {
            let text = written(&[input]);
            assert!(!text.contains(kept), "{input} -> {text}");
        }
    }

    #[test]
    fn lowercase_passwords_followed_by_prose_are_masked() {
        for (input, expected) in [
            (
                "password: hunter please rotate it",
                "password: *** please rotate it",
            ),
            (
                "token: abcdefghij and more words",
                "token: *** and more words",
            ),
            ("secret: hunter please", "secret: *** please"),
        ] {
            assert_eq!(written(&[input]), expected);
        }
    }

    /// Messages a person needs: none of them may lose a word, a path or an id.
    #[test]
    fn twenty_usual_messages_are_printed_as_they_are() {
        let usual = [
            "error: task not found / 找不到任務 (reason=task_not_found)",
            "error: unknown flag: --project",
            "error: missing meta credentials: run `muse login` first",
            "error: invalid token: expired at 2026-12-23T04:00:00Z",
            "error: the backup key: use any file of at least 32 random bytes",
            "error: cannot read /home/user/.local/share/wefton/state/projects.json: permission denied",
            "error: git rev-parse failed at 3ec355ee40b12ef7efc8f2a33d4e6218bb51f7a9",
            "merged 353b3b2a5a6c30a478d5fc1a9cc629e3c0bdd538 into refs/heads/main",
            "sha256:2b34d862c3935edc164c59617f4ad54cd98d17f4d3116d9ab1b9b0476e238385",
            "created task_0123456789abcdef0123456789abcdef in proj_248d25e8fd74497db40929e938b30332",
            "added mem_0433eaa5dc81495798bd67286dadb565 (0 pruned)",
            "See https://example.com/docs/setup#sign-in and run wefton setup.",
            "printf %s \"$key\" | wefton setup --operation api-paste --runtime pi.pi",
            "backup create --output <path> --key-file <path> [--data-dir <path>]",
            "{\"present\":true,\"source\":\"keyring\"}",
            "{\"inputTokens\":1200,\"outputTokens\":85,\"tokensBefore\":10}",
            "policy.limits.checks_run must be \"runner\", \"claimed\" or \"off\" (reason=checks_run_invalid)",
            "錯誤：找不到登入檔；請先執行 wefton login codex",
            "disk_floor_gb must be lower than disk_warn_gb / disk_floor_gb 必須小於 disk_warn_gb",
            "Set EXAMPLE_API_KEY in your environment, then run the command again.",
        ];
        for message in usual {
            let line = format!("{message}\n");
            assert_eq!(written(&[&line]), line);
        }
    }
}

//! A single command per physical line. Never invoke a shell.
use super::*;
use std::io::Read;

pub(super) fn stdin() -> Result<Vec<u8>, WeftonError> {
    if crate::mcp_stdio::in_mcp_stdio() {
        return Err(refusal(
            "batch_stdin_unavailable",
            "MCP owns stdin, use batch --file / MCP 使用標準輸入，請用 batch --file",
        ));
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::io::stdin()
            .lock()
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes);
        let _ = sender.send(read.map(|_| bytes));
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(60))
        .map_err(|_| {
            refusal(
                "batch_stdin_timeout",
                "batch input timed out / 批次輸入逾時",
            )
        })?
        .map_err(|_| {
            refusal(
                "batch_stdin_io",
                "cannot read batch input / 無法讀取批次輸入",
            )
        })
}

pub(super) fn words(row: &str, line: usize) -> Result<Vec<String>, WeftonError> {
    let mut args = Vec::new();
    let mut arg = String::new();
    let mut started = false;
    let mut quote = None;
    let mut chars = row.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some('\'') => arg.push(ch),
            _ if ch == '\\' => {
                let escaped = chars.next().ok_or_else(|| malformed(line))?;
                if quote.is_some() && !matches!(escaped, '\\' | '"' | '$' | '`') {
                    arg.push('\\');
                }
                arg.push(escaped);
            }
            _ if matches!(ch, '$' | '`') => return Err(malformed(line)),
            Some(_) => arg.push(ch),
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '#' if !started => break,
                '|' | '<' | '>' | ';' | '&' | '(' | ')' => return Err(malformed(line)),
                ' ' | '\t' | '\r' => {
                    if started {
                        args.push(std::mem::take(&mut arg));
                        if args.len() > MAX_ARGS + 1 {
                            return Err(too_large("64 arguments / 64 個引數"));
                        }
                        started = false;
                    }
                    continue;
                }
                _ => arg.push(ch),
            },
        }
        started = true;
    }
    if quote.is_some() {
        return Err(malformed(line));
    }
    if started {
        args.push(arg);
    }
    if args
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "wefton" | "./wefton"))
    {
        args.remove(0);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_batch_defers_line_after_limit_without_weakening_regular_batches() {
        let lines = format!("{}# comment\n\nkey | bad\n", "key Return\n".repeat(24));
        let (ops, next) = parse_ops(lines.as_bytes(), 24).unwrap();
        assert_eq!((ops.len(), next), (24, Some(27)));
        assert!(parse_input(lines.as_bytes(), false).is_err());
        let many = "key Return\n".repeat(101);
        assert!(parse_input(many.as_bytes(), false).is_err());
        assert_eq!(parse_ops(many.as_bytes(), 24).unwrap().1, Some(25));
    }

    #[test]
    fn batch_lex_quotes_escapes_and_shell_operators() {
        let words = words(
            r#"wefton task 'two words' "" a\ b a#b 'c$d' "a\b" a"b" # end"#,
            1,
        )
        .unwrap();
        assert_eq!(
            words,
            ["task", "two words", "", "a b", "a#b", "c$d", "a\\b", "ab"]
        );
        for bad in [
            "a | b", "a && b", "a;b", "a >b", "$x", "\"$x\"", "`id`", "a'", "a\\",
        ] {
            assert!(super::words(bad, 1).is_err(), "{bad}");
        }
    }
}

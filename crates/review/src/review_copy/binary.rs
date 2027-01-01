//! What of a change is noted instead of shown as text: the patch pairs its
//! sections with the raw list by position, and git's own look at the content
//! (attributes read from the empty tree) decides what is binary. This module
//! only words the notes; no second classification pass reads the content.
//! 記事的寫法：顯示與否由補綴與清單的位置配對及 Git 自身判定。

/// A worker's name for a note: valid text is escaped as before; anything else
/// is escaped byte by byte, so the note stays one unambiguous name.
pub(crate) fn escape_name(path: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(path) {
        return text.escape_debug().to_string();
    }
    let mut out = String::new();
    for byte in path {
        match byte {
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            b'\r' => out.push_str("\\r"),
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(*byte as char),
            _ => out.push_str(&format!("\\x{byte:02x}")),
        }
    }
    out
}

/// Note bytes at most: past this many the rest are counted, not named.
pub(crate) const NOTE_BUDGET: usize = 1024 * 1024;

/// One noted entry's line, with its size in bytes for the count of the rest.
pub(crate) fn binary_line(path: &[u8], size: u64, id: &str) -> (String, u64) {
    (
        format!(
            "\nbinary, changed, {size} bytes, {id}: \"{}\" / 二進位檔已變更",
            escape_name(path)
        ),
        size,
    )
}

/// One changed submodule's line: both ids, never fetched and never crashing.
pub(crate) fn submodule_line(path: &[u8], old: &str, new: &str) -> (String, u64) {
    (
        format!(
            "\nsubmodule, changed, {old}..{new}: \"{}\". Its section is not shown. / 子模組已變更，未顯示內容。",
            escape_name(path)
        ),
        0,
    )
}

/// The lines that name what the patch leaves out, each with its kind, size
/// and hash. Past the budget the rest are counted with their total bytes
/// instead of named one by one.
pub(crate) fn capped(lines: &[(String, u64)]) -> Vec<u8> {
    let mut text = String::new();
    let mut named = 0;
    for (line, _) in lines {
        if text.len() + line.len() > NOTE_BUDGET {
            break;
        }
        text.push_str(line);
        named += 1;
    }
    let rest = lines.len() - named;
    if rest > 0 {
        let rest_bytes: u64 = lines.iter().skip(named).map(|(_, size)| size).sum();
        text.push_str(&format!(
            "\nand {rest} more noted changes not shown above, {rest_bytes} bytes in total / 另有 {rest} 筆變更未列出，共 {rest_bytes} 位元組"
        ));
    }
    if !lines.is_empty() {
        text.push('\n');
    }
    text.into_bytes()
}

/// The line that says the sum: shown and noted add up to the entries, always.
/// Nothing changed means nothing said: an empty diff stays empty.
pub(crate) fn count_line(total: usize, shown: usize, noted: usize) -> Vec<u8> {
    if total == 0 {
        return Vec::new();
    }
    let mut line = format!("\n{total} changed entries: {shown} shown as text, {noted} noted");
    // Keep complete text patches byte-for-byte stable. Translate the
    // omission summary alongside the notes only when we omit content.
    if noted > 0 {
        line.push_str(&format!(
            " / 共 {total} 筆變更，顯示 {shown} 筆文字，另註 {noted} 筆"
        ));
    }
    line.push('\n');
    line.into_bytes()
}

#[cfg(test)]
mod binary_note_tests {
    use super::*;

    #[test]
    fn noted_names_carry_size_hash_and_kind() {
        let lines = [
            binary_line(b"src/main.rs", 700, &"b".repeat(40)),
            submodule_line(b"sub", &"c".repeat(40), &"d".repeat(40)),
        ];
        let text = String::from_utf8(capped(&lines)).expect("notes are text");
        assert!(text.contains("二進位檔已變更") && text.contains("子模組已變更"));
        assert!(text.contains("binary, changed, 700 bytes"), "{text}");
        assert!(text.contains(&"b".repeat(40)), "{text}");
        assert!(text.contains("\"src/main.rs\""), "{text}");
        assert!(
            text.contains(&format!(
                "submodule, changed, {}..{}: \"sub\". Its section is not shown.",
                "c".repeat(40),
                "d".repeat(40)
            )),
            "{text}"
        );
    }

    #[test]
    fn noted_names_quote_a_hostile_name() {
        let lines = [
            binary_line(b"a\n../../x", 1, &"c".repeat(40)),
            binary_line(b"\xff\xfe", 2, &"d".repeat(40)),
        ];
        let text = String::from_utf8(capped(&lines)).expect("notes are text");
        assert!(text.contains("a\\n../../x"), "{text}");
        assert!(!text.contains("a\n../../x"), "{text}");
        assert!(text.contains("\\xff\\xfe"), "{text}");
    }

    #[test]
    fn past_the_budget_notes_are_counted_not_silent() {
        let lines: Vec<(String, u64)> = (0..4001)
            .map(|n| {
                binary_line(
                    format!("long-name-{n}-{}", "x".repeat(300)).as_bytes(),
                    12,
                    &"a".repeat(40),
                )
            })
            .collect();
        let text = String::from_utf8(capped(&lines)).expect("notes are text");
        assert!(text.contains("long-name-0"), "{text}");
        assert!(text.contains("筆變更未列出"));
        assert!(text.contains("not shown above"), "{text}");
        assert!(text.contains("bytes in total"), "{text}");
        assert!(text.len() <= NOTE_BUDGET + 1024, "{}", text.len());
        let short: Vec<(String, u64)> = (0..4001)
            .map(|n| binary_line(format!("b{n}").as_bytes(), 12, &"a".repeat(40)))
            .collect();
        let text = String::from_utf8(capped(&short)).expect("notes are text");
        assert!(text.contains("b4000"), "{text}");
        assert!(!text.contains("not shown above"), "{text}");
    }

    #[test]
    fn the_count_line_says_the_sum() {
        let line = String::from_utf8(count_line(10, 7, 3)).expect("text");
        assert!(line.contains("共 10 筆變更"));
        assert!(line.contains("10 changed entries"), "{line}");
        assert!(line.contains("7 shown as text"), "{line}");
        assert!(line.contains("3 noted"), "{line}");
        assert_eq!(
            count_line(1, 1, 0),
            b"\n1 changed entries: 1 shown as text, 0 noted\n"
        );
        assert!(count_line(0, 0, 0).is_empty());
    }
}

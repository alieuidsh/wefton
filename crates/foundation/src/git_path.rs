//! A path quoted the way git quotes it with `core.quotePath` (the default):
//! printable ASCII stays plain, anything else (control bytes, DEL,
//! `"` and `\`, bytes above DEL) is wrapped in double quotes with
//! C-style escapes (`\n`, `\"`, `\\`, octal `\NNN` for the rest).
//! The quote is lossless: two different byte strings never quote equal,
//! so quoted names stay comparable across the join request (which names
//! conflicts) and the join verification (which names touched files).
//! 其中任何不同位元組序列的引號形式皆不相同。

/// Quote `raw` losslessly: plain for printable ASCII, C-style quotes else.
pub fn quote_lossless(raw: &[u8]) -> String {
    let needs_quotes = raw.is_empty()
        || raw
            .iter()
            .any(|byte| !matches!(byte, 0x20..=0x21 | 0x23..=0x5b | 0x5d..=0x7e));
    if !needs_quotes {
        return String::from_utf8_lossy(raw).into_owned();
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for byte in raw {
        match byte {
            b'\x07' => out.push_str("\\a"),
            b'\x08' => out.push_str("\\b"),
            b'\x0c' => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'\x0b' => out.push_str("\\v"),
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(*byte as char),
            _ => out.push_str(&format!("\\{byte:03o}")),
        }
    }
    out.push('"');
    out
}

/// At most this many file names are shown in a message; the rest are
/// counted and the list command names them.
pub const MESSAGE_NAMES_MAX: usize = 20;
/// At most this many bytes per shown name; longer names are shortened in
/// the middle so at least one name is always shown, never an empty head.
pub const MESSAGE_NAME_BYTES_MAX: usize = 200;

/// Shorten `name` to [`MESSAGE_NAME_BYTES_MAX`] bytes, keeping the head
/// and the tail around a `...` middle, on character boundaries.
pub fn shorten_name(name: &str) -> String {
    if name.len() <= MESSAGE_NAME_BYTES_MAX {
        return name.to_string();
    }
    let mut head = MESSAGE_NAME_BYTES_MAX / 2;
    while head > 0 && !name.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = name.len() - (MESSAGE_NAME_BYTES_MAX - head - 3);
    while tail < name.len() && !name.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}...{}", &name[..head], &name[tail.min(name.len())..])
}

/// Split `names` into the shown head (at most `MESSAGE_NAMES_MAX` names,
/// each shortened to [`MESSAGE_NAME_BYTES_MAX`] bytes) and the count of
/// the rest, so a message names the first files and counts what the list
/// command shows. At least one name is always shown when any is given.
pub fn display_list(names: &[String]) -> (Vec<String>, usize) {
    let shown: Vec<String> = names
        .iter()
        .take(MESSAGE_NAMES_MAX.max(1))
        .map(|name| shorten_name(name))
        .collect();
    let rest = names.len().saturating_sub(shown.len());
    (shown, rest)
}

#[cfg(test)]
mod git_path_tests {
    use super::quote_lossless;

    #[test]
    fn plain_names_stay_plain() {
        for name in ["f.txt", "sp ace.txt", "a,b.txt", "dir/f.rs"] {
            assert_eq!(quote_lossless(name.as_bytes()), name, "{name}");
        }
    }

    #[test]
    fn awkward_names_are_quoted_like_git() {
        assert_eq!(quote_lossless("a\nb.txt".as_bytes()), "\"a\\nb.txt\"");
        assert_eq!(quote_lossless("a\"b".as_bytes()), "\"a\\\"b\"");
        assert_eq!(quote_lossless("a\\b".as_bytes()), "\"a\\\\b\"");
        assert_eq!(quote_lossless("a\tb".as_bytes()), "\"a\\tb\"");
        // Non-ASCII bytes quote as octal, exactly like git status does.
        assert_eq!(
            quote_lossless("sneaky-café.txt".as_bytes()),
            "\"sneaky-caf\\303\\251.txt\""
        );
    }

    #[test]
    fn quoting_is_lossless() {
        // Two different byte strings never quote equal, and invalid UTF-8
        // is never dropped or merged with another name.
        let first = quote_lossless(b"bin\xffname.txt");
        let second = quote_lossless(b"bin\xfename.txt");
        assert_eq!(first, "\"bin\\377name.txt\"");
        assert_ne!(first, second);
    }

    #[test]
    fn display_list_shows_the_head_and_counts_the_rest() {
        let names: Vec<String> = (0..65).map(|n| format!("c{n:02}.txt")).collect();
        let (shown, rest) = super::display_list(&names);
        assert_eq!(shown.len(), super::MESSAGE_NAMES_MAX);
        assert_eq!(shown[19], "c19.txt");
        assert_eq!(rest, 65 - super::MESSAGE_NAMES_MAX);
        let (shown, rest) = super::display_list(&names[..3]);
        assert_eq!(shown.len(), 3);
        assert_eq!(rest, 0);
    }

    #[test]
    fn display_list_always_shows_at_least_one_shortened_name() {
        // One name past every budget is still shown, shortened in the
        // middle: the message never reads "conflict: ; and 1 more".
        let long = format!("{}.txt", "d".repeat(5000));
        let (shown, rest) = super::display_list(std::slice::from_ref(&long));
        assert_eq!(shown.len(), 1);
        assert_eq!(rest, 0);
        assert!(shown[0].len() <= super::MESSAGE_NAME_BYTES_MAX);
        assert!(shown[0].contains("..."), "{}", shown[0]);
        assert!(shown[0].starts_with("ddd"), "{}", shown[0]);
        assert!(shown[0].ends_with(".txt"), "{}", shown[0]);
        // Thousands of names stay linear: the head is sliced, never
        // scanned for a fit.
        let many: Vec<String> = (0..6000).map(|n| format!("f{n:05}.txt")).collect();
        let (shown, rest) = super::display_list(&many);
        assert_eq!(shown.len(), super::MESSAGE_NAMES_MAX);
        assert_eq!(rest, 6000 - super::MESSAGE_NAMES_MAX);
    }
}

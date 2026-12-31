//! One copy-pasteable next command per step answer.
//!
//! Every step of the leader flow prints exactly one `next:` line (and zero or
//! more `also:` alternatives): the complete next command, ready to be copied.
//! JSON answers keep stdout pure and print the line on stderr instead. A test
//! takes the next command out of the last answer by reading these lines.
//!
//! Every value can be printed: a value that holds characters the reader
//! cannot see (control characters, Unicode class Cf, U+2028/2029) shows
//! those characters as numbers, and the line still runs with exactly the
//! true value. Only a value that ends in a line break has no single-line
//! form (the shell strips trailing newlines from `$(...)`); there the
//! renderers show a sentence that names the folder instead.

fn bare(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'=' | b'+' | b',' | b'%'
                )
        })
}

/// Format characters (Unicode class Cf) as inclusive ranges: bidi marks,
/// zero-width space and joiners, the soft hyphen, the word joiner, the
/// byte-order mark and the other invisible format controls, as numbers so
/// no invisible character hides in this source.
const FORMAT_CODEPOINTS: &[(u32, u32)] = &[
    (0x00AD, 0x00AD),   // soft hyphen
    (0x061C, 0x061C),   // arabic letter mark
    (0x06DD, 0x06DD),   // arabic end of ayah
    (0x070F, 0x070F),   // syriac abbreviation mark
    (0x17B4, 0x17B5),   // khmer vowel inherent aq/aa
    (0x180B, 0x180E),   // mongolian free variation selectors, vowel separator
    (0x200B, 0x200F),   // zero-width space, non-joiner, joiner, lrm, rlm
    (0x202A, 0x202E),   // embeddings, overrides, pop
    (0x2060, 0x2064),   // word joiner, invisible operators
    (0x2066, 0x206F),   // isolates, inhibit controls
    (0xFEFF, 0xFEFF),   // byte-order mark
    (0xFFF9, 0xFFFB),   // interlinear annotation anchors
    (0x1BCA0, 0x1BCA3), // shorthand format controls
    (0x1D173, 0x1D17A), // musical symbol formatting
    (0xE0000, 0xE007F), // language tag, tag characters
];

/// Whether a character stays invisible on screen: a control character, a
/// format character (Unicode class Cf) or a Unicode line/paragraph
/// separator. Such characters show as numbers, never raw.
fn is_hidden(c: char) -> bool {
    if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
        return true;
    }
    let value = u32::from(c);
    FORMAT_CODEPOINTS
        .iter()
        .any(|&(low, high)| low <= value && value <= high)
}

/// Whether a value holds characters the reader cannot see; then the
/// quoting functions show those characters as numbers.
pub fn needs_visible_encoding(value: &str) -> bool {
    value.chars().any(is_hidden)
}

/// Whether a value ends in a line break: the shell strips trailing
/// newlines from `$(...)`, so no single-line quoting runs with the true
/// value, and the builders show [`line_break_notice`] instead.
pub fn ends_in_line_break(value: &str) -> bool {
    value.ends_with('\n')
}

/// The folder a value lives in: the parent of a path, else the run folder.
fn parent_folder(value: &str) -> &str {
    let mut rest = value.trim_end_matches('\n');
    loop {
        rest = rest.trim_end_matches('\n');
        match rest.rsplit_once('/') {
            Some(("", _)) => return "/",
            Some((parent, _)) if !parent.ends_with('\n') => return parent,
            Some((parent, _)) => rest = parent,
            None => return ".",
        }
    }
}

/// The sentence shown instead of a command with a value that ends in a
/// line break: the reason, how to rename it, and the folder in which it
/// lies (quoted by the same quoting function, so its own hidden
/// characters show as numbers too).
pub fn line_break_notice(value: &str) -> String {
    format!(
        "the name ends in a line break: rename it, for example with `mv`; it lies in {}",
        quote_posix(parent_folder(value), true)
    )
}

fn push_octal(text: &mut String, byte: u8) {
    text.push('\\');
    text.push((b'0' + (byte >> 6)) as char);
    text.push((b'0' + ((byte >> 3) & 7)) as char);
    text.push((b'0' + (byte & 7)) as char);
}

fn push_visible_posix(text: &mut String, value: &str, first: &mut bool) {
    for c in value.chars() {
        if is_hidden(c) {
            let mut encoded = [0u8; 4];
            for byte in c.encode_utf8(&mut encoded).bytes() {
                push_octal(text, byte);
            }
        } else if c == '%' {
            text.push_str("%%");
        } else if c == '\\' {
            text.push_str("\\\\");
        } else if c == '\'' {
            text.push_str("'\\''");
        } else if *first && c == '-' {
            // A format starting with `-` reads as printf options on some
            // shells (`-v` on bash), so the dash shows as octal too.
            text.push_str("\\055");
        } else {
            text.push(c);
        }
        *first = false;
    }
}

/// Quote one word for a POSIX shell. Values without hidden characters
/// render as today (bare, or single-quoted); a value that holds hidden
/// characters renders as `"$(printf '<text>')"`: plain sh (dash and bash
/// alike), every hidden character as the octal of its UTF-8 bytes, `%` as
/// `%%`, `\` as `\\`, `'` as `'\''`, a dash at the very start as `\055`,
/// and all other characters as they are. The line runs with exactly the
/// true value, and one sees that something hidden is in it. `force`
/// preserves always-quoted displays. A value that ends in a line break
/// shows [`line_break_notice`] instead: the shell would strip it.
pub fn quote_posix(value: &str, force: bool) -> String {
    if ends_in_line_break(value) {
        return line_break_notice(value);
    }
    if !needs_visible_encoding(value) {
        if !force && bare(value) {
            return value.to_owned();
        }
        return format!("'{}'", value.replace('\'', "'\\''"));
    }
    let mut text = String::with_capacity(value.len() + 16);
    push_visible_posix(&mut text, value, &mut true);
    format!("\"$(printf '{text}')\"")
}

/// Quote one word of raw bytes (a folder name that is not valid UTF-8)
/// for a POSIX shell: valid UTF-8 renders exactly as [`quote_posix`],
/// and every byte outside valid UTF-8 shows as octal, so the line runs
/// with exactly the true bytes. A value that ends in a line break shows
/// [`line_break_notice`] instead: the shell would strip it.
pub fn quote_posix_bytes(value: &[u8]) -> String {
    if value.ends_with(b"\n") {
        return line_break_notice(&String::from_utf8_lossy(value));
    }
    if let Ok(text) = std::str::from_utf8(value)
        && !needs_visible_encoding(text)
    {
        return quote_posix(text, false);
    }
    let mut text = String::with_capacity(value.len() + 16);
    let mut first = true;
    for chunk in value.utf8_chunks() {
        push_visible_posix(&mut text, chunk.valid(), &mut first);
        for byte in chunk.invalid() {
            push_octal(&mut text, *byte);
            first = false;
        }
    }
    format!("\"$(printf '{text}')\"")
}

/// Quote one word for PowerShell. Values without hidden characters render
/// as today; a value that holds hidden characters renders as a bracketed
/// `'plain' + [char]0x.... + ...` join, so the hidden characters show as
/// numbers and still join into exactly the true value.
pub fn quote_powershell(value: &str, force: bool) -> String {
    if ends_in_line_break(value) {
        return line_break_notice(value);
    }
    if !needs_visible_encoding(value) {
        if !force && bare(value) && !value.starts_with('@') {
            return value.to_owned();
        }
        return format!("'{}'", value.replace('\'', "''"));
    }
    let mut parts = Vec::new();
    let mut plain = String::new();
    for c in value.chars() {
        if is_hidden(c) {
            if !plain.is_empty() {
                parts.push(format!("'{}'", plain.replace('\'', "''")));
                plain.clear();
            }
            let code = u32::from(c);
            if code > 0xFFFF {
                parts.push(format!("[char]::ConvertFromUtf32(0x{code:X})"));
            } else {
                parts.push(format!("[char]0x{code:04X}"));
            }
        } else {
            plain.push(c);
        }
    }
    if !plain.is_empty() {
        parts.push(format!("'{}'", plain.replace('\'', "''")));
    }
    format!("({})", parts.join(" + "))
}

/// Quote one word for the platform shell.
pub fn quote(value: &str) -> String {
    if cfg!(windows) {
        quote_powershell(value, false)
    } else {
        quote_posix(value, false)
    }
}

/// `wefton <words...>`, quoted and ready to be copied. A word that ends in
/// a line break shows [`line_break_notice`] instead: no single-line
/// quoting runs with its true value.
pub fn command(words: &[String]) -> String {
    if let Some(word) = words.iter().find(|word| ends_in_line_break(word)) {
        return line_break_notice(word);
    }
    let mut out = String::from("wefton");
    for word in words {
        out.push(' ');
        out.push_str(&quote(word));
    }
    out
}

/// The primary next command line of an answer. A word that ends in a line
/// break ends the flow with the reason instead of a command that lies.
pub fn next_line(words: &[String]) -> String {
    if let Some(word) = words.iter().find(|word| ends_in_line_break(word)) {
        return format!("next: none ({})", line_break_notice(word));
    }
    format!("next: {}", command(words))
}

/// An alternative next command line of an answer (another role's next step).
/// A word that ends in a line break shows the reason, which no parser runs.
pub fn also_line(words: &[String]) -> String {
    if let Some(word) = words.iter().find(|word| ends_in_line_break(word)) {
        return format!("also: {}", line_break_notice(word));
    }
    format!("also: {}", command(words))
}

/// The end of a flow: nothing follows, with a short bilingual reason.
pub fn next_none(reason_en: &str, reason_zh: &str) -> String {
    format!("next: none ({reason_en} / {reason_zh})")
}

/// One argument of a [`PrintedCommand`]: a positional value, a `--flag value`
/// pair, the `--` end-of-flags guard, raw bytes that are not valid UTF-8,
/// or a fixed word of ours that prints verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintedArg {
    Value(String),
    /// Caller bytes (a folder name that is not valid UTF-8): POSIX shells
    /// render every invalid byte as octal and run with exactly the true
    /// bytes; PowerShell renders them lossily.
    Bytes(Vec<u8>),
    Flag {
        name: String,
        value: String,
    },
    Dash,
    /// Our own fixed text (a `<placeholder>` the reader must replace, an
    /// `a|b` alternative, a word already quoted on purpose): printed
    /// verbatim, never quoted. Only [`PrintedCommand::raw`] and
    /// [`PrintedCommand::flag_raw`] build this, and only with literals
    /// from the call site, never with caller data.
    Raw(String),
    /// A `--name value` pair whose value is our own fixed text: printed
    /// verbatim after a space, exactly as the older messages wrote it.
    RawFlag {
        name: String,
        value: String,
    },
}

fn render_arg(arg: &PrintedArg, powershell: bool) -> String {
    let quote = if powershell {
        quote_powershell
    } else {
        quote_posix
    };
    match arg {
        PrintedArg::Value(value) => quote(value, false),
        PrintedArg::Bytes(bytes) if powershell => {
            quote_powershell(&String::from_utf8_lossy(bytes), false)
        }
        PrintedArg::Bytes(bytes) => quote_posix_bytes(bytes),
        PrintedArg::Raw(word) => word.clone(),
        PrintedArg::Dash => "--".to_owned(),
        PrintedArg::Flag { name, value } => {
            // A leading-dash value binds to its flag with `=` so the program
            // never reads it as another flag.
            if value.starts_with('-') {
                format!("--{name}={}", quote(value, false))
            } else {
                format!("--{name} {}", quote(value, false))
            }
        }
        // Fixed words of ours never start with a dash; the space keeps the
        // older shape byte for byte.
        PrintedArg::RawFlag { name, value } => format!("--{name} {value}"),
    }
}

/// One printed command: the program plus its argument values. Every place
/// that shows a person or an agent a command to paste builds this type and
/// prints it; `Display` quotes each value for the platform shell, so hostile
/// values (spaces, quotes, `;`, `$()`, leading dashes) paste as data and
/// nothing else. Fixed words of ours (`<placeholder>` words the reader
/// must replace, `a|b` alternatives) travel with [`PrintedCommand::raw`]
/// and [`PrintedCommand::flag_raw`] and render verbatim, as before.
///
/// Every value can be printed: characters the reader cannot see show as
/// numbers (octal UTF-8 bytes on POSIX shells, `[char]` codes on
/// PowerShell), and the line runs with exactly the true value; raw bytes
/// that are not valid UTF-8 travel with [`PrintedCommand::arg_bytes`] and
/// show as octal on POSIX shells. Only a value that ends in a line break
/// has no single-line form; then every renderer shows [`line_break_notice`]
/// instead of a command.
///
/// Joining stays easy: push more arguments with [`PrintedCommand::arg`],
/// [`PrintedCommand::flag`] and [`PrintedCommand::dash`], or join whole
/// commands into a pipeline with [`PrintedCommand::pipeline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintedCommand {
    program: String,
    args: Vec<PrintedArg>,
}

impl PrintedCommand {
    /// `program` plus fixed words; values join later with [`PrintedCommand::arg`].
    pub fn new(program: &str, words: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            args: words
                .iter()
                .map(|word| PrintedArg::Value((*word).to_owned()))
                .collect(),
        }
    }

    /// `wefton` plus fixed words.
    pub fn wefton(words: &[&str]) -> Self {
        Self::new("wefton", words)
    }

    /// One more positional value.
    pub fn arg(mut self, value: impl AsRef<str>) -> Self {
        self.args.push(PrintedArg::Value(value.as_ref().to_owned()));
        self
    }

    /// One more positional value from raw bytes (a path that is not valid
    /// UTF-8): POSIX shells run with exactly the true bytes.
    pub fn arg_bytes(mut self, value: &std::ffi::OsStr) -> Self {
        self.args
            .push(PrintedArg::Bytes(value.as_encoded_bytes().to_vec()));
        self
    }

    /// One more `--name value` pair (`--name=value` for a leading dash).
    pub fn flag(mut self, name: &str, value: impl AsRef<str>) -> Self {
        self.args.push(PrintedArg::Flag {
            name: name.trim_start_matches('-').to_owned(),
            value: value.as_ref().to_owned(),
        });
        self
    }

    /// One more fixed word of ours, printed verbatim: a `<placeholder>`
    /// the reader must replace, an `a|b` alternative, or a word already
    /// quoted on purpose (`"<answer>"`). Only call-site literals travel
    /// here, never caller data (that is [`PrintedCommand::arg`]).
    pub fn raw(mut self, word: impl AsRef<str>) -> Self {
        self.args.push(PrintedArg::Raw(word.as_ref().to_owned()));
        self
    }

    /// One more `--name value` pair whose value is our own fixed text
    /// (a `<placeholder>`, an `a|b` alternative): printed verbatim after
    /// a space, exactly as the older messages wrote it. Caller data
    /// travels with [`PrintedCommand::flag`] instead.
    pub fn flag_raw(mut self, name: &str, value: impl AsRef<str>) -> Self {
        self.args.push(PrintedArg::RawFlag {
            name: name.to_owned(),
            value: value.as_ref().to_owned(),
        });
        self
    }

    /// One more positional value that is either caller data or our own
    /// fixed `placeholder`: the placeholder prints verbatim, anything
    /// else quotes as data.
    pub fn arg_or_placeholder(mut self, value: impl AsRef<str>, placeholder: &str) -> Self {
        let value = value.as_ref();
        let arg = if value == placeholder {
            PrintedArg::Raw(value.to_owned())
        } else {
            PrintedArg::Value(value.to_owned())
        };
        self.args.push(arg);
        self
    }

    /// One more `--name value` pair whose value is either caller data or
    /// our own fixed `placeholder` (an unknown id, an unseated leader):
    /// the placeholder prints verbatim, anything else quotes as data.
    pub fn flag_or_placeholder(
        mut self,
        name: &str,
        value: impl AsRef<str>,
        placeholder: &str,
    ) -> Self {
        let value = value.as_ref();
        let arg = if value == placeholder {
            PrintedArg::RawFlag {
                name: name.to_owned(),
                value: value.to_owned(),
            }
        } else {
            PrintedArg::Flag {
                name: name.to_owned(),
                value: value.to_owned(),
            }
        };
        self.args.push(arg);
        self
    }

    /// [`PrintedCommand::flag`] when the value is present, else nothing.
    /// Site-specific filters (empty actors, `human:runner`) stay at the call site.
    pub fn opt_flag(mut self, name: &str, value: Option<&str>) -> Self {
        if let Some(value) = value {
            self.args.push(PrintedArg::Flag {
                name: name.to_owned(),
                value: value.to_owned(),
            });
        }
        self
    }

    /// The `--` end-of-flags guard before dash-led positional values. It ends
    /// flag parsing, so flags must come first: `cmd --flag v -- <positional>`.
    /// Call sites that mix flags after positionals reorder first.
    pub fn dash(mut self) -> Self {
        self.args.push(PrintedArg::Dash);
        self
    }

    /// The sentence when a word (the program, a flag name or a value)
    /// ends in a line break, if any; then every renderer shows it instead
    /// of a command.
    fn line_break_sentence(&self) -> Option<String> {
        if ends_in_line_break(&self.program) {
            return Some(line_break_notice(&self.program));
        }
        self.args.iter().find_map(|arg| match arg {
            PrintedArg::Value(value) if ends_in_line_break(value) => Some(line_break_notice(value)),
            PrintedArg::Bytes(bytes) if bytes.ends_with(b"\n") => {
                Some(line_break_notice(&String::from_utf8_lossy(bytes)))
            }
            PrintedArg::Raw(word) if ends_in_line_break(word) => Some(line_break_notice(word)),
            PrintedArg::Flag { name, value } => {
                if ends_in_line_break(name) {
                    Some(line_break_notice(name))
                } else if ends_in_line_break(value) {
                    Some(line_break_notice(value))
                } else {
                    None
                }
            }
            PrintedArg::RawFlag { name, value } => {
                if ends_in_line_break(name) {
                    Some(line_break_notice(name))
                } else if ends_in_line_break(value) {
                    Some(line_break_notice(value))
                } else {
                    None
                }
            }
            _ => None,
        })
    }

    /// The command line for a POSIX shell, or the sentence when a word ends
    /// in a line break.
    pub fn to_sh(&self) -> String {
        if let Some(sentence) = self.line_break_sentence() {
            return sentence;
        }
        let mut out = self.program.clone();
        for arg in &self.args {
            out.push(' ');
            out.push_str(&render_arg(arg, false));
        }
        out
    }

    /// The command line for PowerShell, or the sentence when a word ends in
    /// a line break.
    pub fn to_powershell(&self) -> String {
        if let Some(sentence) = self.line_break_sentence() {
            return sentence;
        }
        let mut out = self.program.clone();
        for arg in &self.args {
            out.push(' ');
            out.push_str(&render_arg(arg, true));
        }
        out
    }

    /// `left | right | ...` for multi-command lines (pipelines into `wefton`).
    /// A part with a word that ends in a line break turns the whole pipeline
    /// into its sentence.
    pub fn pipeline(parts: &[&PrintedCommand]) -> String {
        if let Some(sentence) = parts.iter().find_map(|part| part.line_break_sentence()) {
            return sentence;
        }
        parts
            .iter()
            .map(|part| part.to_string())
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

impl std::fmt::Display for PrintedCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if cfg!(windows) {
            f.write_str(&self.to_powershell())
        } else {
            f.write_str(&self.to_sh())
        }
    }
}

/// `--data-dir <path>` when the caller selected the data root with the flag,
/// so the printed command reaches the same root; otherwise nothing (the next
/// command inherits the same environment or default).
pub fn data_dir_args(data_dir: &std::path::Path, data_source: &str) -> Vec<String> {
    if data_source == "flag"
        && let Some(path) = data_dir.to_str()
    {
        vec!["--data-dir".to_string(), path.to_string()]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_words_stay_bare() {
        assert_eq!(
            command(&[
                "task".to_string(),
                "show".to_string(),
                "task_abc".to_string(),
                "--actor".to_string(),
                "human:op".to_string()
            ]),
            "wefton task show task_abc --actor human:op"
        );
    }

    #[test]
    fn text_with_spaces_is_quoted() {
        assert_eq!(
            quote("TASK_REPORT t: COMPLETE done"),
            "'TASK_REPORT t: COMPLETE done'"
        );
        if cfg!(windows) {
            assert_eq!(quote("it's"), "'it''s'");
        } else {
            assert_eq!(quote("it's"), "'it'\\''s'");
        }
    }

    #[test]
    fn quote_powershell_escapes_apostrophes_and_splat_names() {
        assert_eq!(quote_powershell("it's", false), "'it''s'");
        assert_eq!(quote_powershell("@items", false), "'@items'");
        assert_eq!(quote_posix("it's", false), "'it'\\''s'");
    }

    #[test]
    fn printed_command_quotes_values_and_binds_dashes() {
        let command = PrintedCommand::wefton(&["task", "show"])
            .arg("-p; touch x")
            .flag("--project", "my proj")
            .flag("actor", "-x")
            .opt_flag("run", None)
            .opt_flag("effort", Some("high"));
        assert_eq!(
            command.to_sh(),
            "wefton task show '-p; touch x' --project 'my proj' --actor=-x --effort high"
        );
    }

    #[test]
    fn printed_command_dash_guard_ends_flags() {
        let command = PrintedCommand::wefton(&["message", "send"])
            .flag("task", "t1")
            .dash()
            .arg("-worker")
            .arg("<answer>");
        assert_eq!(
            command.to_sh(),
            "wefton message send --task t1 -- -worker '<answer>'"
        );
    }

    #[test]
    fn printed_command_raw_words_render_verbatim() {
        let command = PrintedCommand::wefton(&["message", "send"])
            .raw("<worker>")
            .raw("\"<answer>\"")
            .flag("task", "t1")
            .flag_raw("actor", "human:<name>");
        assert_eq!(
            command.to_sh(),
            "wefton message send <worker> \"<answer>\" --task t1 --actor human:<name>"
        );
        assert_eq!(
            command.to_powershell(),
            "wefton message send <worker> \"<answer>\" --task t1 --actor human:<name>"
        );
        let resume = PrintedCommand::wefton(&["agent", "resume"])
            .arg("a1")
            .flag_raw("actor", "agent:<leader>|human:<name>");
        assert_eq!(
            resume.to_string(),
            "wefton agent resume a1 --actor agent:<leader>|human:<name>"
        );
        let known = PrintedCommand::wefton(&["task", "show"])
            .flag_or_placeholder("task", "task_1", "<task>");
        assert_eq!(known.to_sh(), "wefton task show --task task_1");
        let unknown = PrintedCommand::wefton(&["task", "show"])
            .flag_or_placeholder("task", "<task>", "<task>");
        assert_eq!(unknown.to_sh(), "wefton task show --task <task>");
        let hostile =
            PrintedCommand::wefton(&["task", "show"]).flag_or_placeholder("task", "a b", "<task>");
        assert_eq!(hostile.to_sh(), "wefton task show --task 'a b'");
        let positional = PrintedCommand::wefton(&["review", "assign"])
            .arg_or_placeholder("<task-id>", "<task-id>");
        assert_eq!(positional.to_sh(), "wefton review assign <task-id>");
    }

    #[test]
    fn printed_command_pipeline_joins() {
        let left = PrintedCommand::new("printf", &["%s", "a b"]);
        let right = PrintedCommand::wefton(&["review", "integrate"]).flag("json", "x");
        assert_eq!(
            PrintedCommand::pipeline(&[&left, &right]),
            "printf %s 'a b' | wefton review integrate --json x"
        );
    }

    #[test]
    fn hidden_characters_are_controls_format_and_separators() {
        // Controls (Cc), each format range (Cf), and the two separators.
        let mut hidden = vec![
            0x0000, 0x0009, 0x000A, 0x000D, 0x001B, 0x007F, 0x0085, 0x009F, 0x2028, 0x2029,
        ];
        for &(low, high) in super::FORMAT_CODEPOINTS {
            hidden.push(low);
            hidden.push(low + (high - low) / 2);
            hidden.push(high);
        }
        for code in hidden {
            let c = char::from_u32(code).unwrap();
            assert!(is_hidden(c), "U+{code:04X}");
            assert!(needs_visible_encoding(&format!("a{c}b")), "U+{code:04X}");
        }
        // Everything else stays as it is: punctuation, spaces, CJK, plain
        // emoji, combining marks, even the variation selector (Mn, not Cf).
        for plain in [
            "plain-._/:@=+,%",
            "",
            "; $(touch x) `id` 'a b' -p --a=b",
            " ",
            "中文日本語한국어",
            "👩💻",
            "e\u{301}",
            "❤️",
            "\u{A0}",
        ] {
            assert!(!needs_visible_encoding(plain), "{plain:?}");
        }
        assert!(!ends_in_line_break("a\nb"));
        assert!(ends_in_line_break("a\n"));
        assert!(ends_in_line_break("\n"));
    }

    #[test]
    fn posix_hidden_characters_show_as_octal() {
        // The sheet's example: U+202E is UTF-8 E2 80 AE.
        assert_eq!(
            quote_posix("a\u{202E}b", false),
            "\"$(printf 'a\\342\\200\\256b')\""
        );
        // Controls, each byte as three octal digits: no ambiguity when a
        // digit follows.
        assert_eq!(quote_posix("a\n2", false), "\"$(printf 'a\\0122')\"");
        assert_eq!(quote_posix("\ta", false), "\"$(printf '\\011a')\"");
        // `%`, `\` and `'` keep their printf/single-quote meaning escaped.
        assert_eq!(
            quote_posix("100%\u{200B}\\", false),
            "\"$(printf '100%%\\342\\200\\213\\\\')\""
        );
        assert_eq!(
            quote_posix("it's\u{200B}here", false),
            "\"$(printf 'it'\\''s\\342\\200\\213here')\""
        );
        // A dash at the very start would read as printf options (`-v` on
        // bash); later dashes stay.
        assert_eq!(
            quote_posix("-v\u{200B}x-y", false),
            "\"$(printf '\\055v\\342\\200\\213x-y')\""
        );
        // `$`, backticks and double quotes stay: single quotes guard them.
        assert_eq!(
            quote_posix("$(x)\u{200B}`y`\"z\"", false),
            "\"$(printf '$(x)\\342\\200\\213`y`\"z\"')\""
        );
        // An emoji made with a joiner takes the same form: no exceptions.
        assert_eq!(
            quote_posix("👩\u{200D}💻", false),
            "\"$(printf '👩\\342\\200\\215💻')\""
        );
        // Values without hidden characters render exactly as today.
        assert_eq!(quote_posix("plain-._/:@=+,%", false), "plain-._/:@=+,%");
        assert_eq!(quote_posix("a b", false), "'a b'");
        assert_eq!(quote_posix("it's", false), "'it'\\''s'");
    }

    #[test]
    fn powershell_hidden_characters_join_as_char_codes() {
        assert_eq!(
            quote_powershell("a\u{200E}b", false),
            "('a' + [char]0x200E + 'b')"
        );
        assert_eq!(quote_powershell("\u{200B}b", false), "([char]0x200B + 'b')");
        assert_eq!(quote_powershell("a\u{200B}", false), "('a' + [char]0x200B)");
        assert_eq!(quote_powershell("\u{202E}", false), "([char]0x202E)");
        assert_eq!(
            quote_powershell("it's\u{200B}x", false),
            "('it''s' + [char]0x200B + 'x')"
        );
        assert_eq!(
            quote_powershell("a\nb", false),
            "('a' + [char]0x000A + 'b')"
        );
        assert_eq!(quote_powershell("plain", false), "plain");
        assert_eq!(quote_powershell("a b", false), "'a b'");
    }

    #[test]
    fn trailing_newline_sentence_names_the_folder() {
        // Bare names live in the run folder, paths in their parent.
        assert_eq!(
            quote_posix("name\n", false),
            "the name ends in a line break: rename it, for example with `mv`; it lies in '.'"
        );
        assert_eq!(
            quote_posix("/data/a\nb/wefton.db\n", false),
            "the name ends in a line break: rename it, for example with `mv`; it lies in \"$(printf '/data/a\\012b')\""
        );
        assert_eq!(
            quote_posix("/\n", false),
            "the name ends in a line break: rename it, for example with `mv`; it lies in '/'"
        );
        // The builders show the same sentence, never a lying command.
        let copy = PrintedCommand::new("cp", &[])
            .arg("/data/ok/snapshot")
            .arg("/data/ok/wefton.db\n");
        assert_eq!(copy.to_sh(), line_break_notice("/data/ok/wefton.db\n"));
        assert_eq!(copy.to_powershell(), copy.to_sh());
        assert_eq!(copy.to_string(), copy.to_sh());
        let words = ["task".to_string(), "t\n".to_string()];
        assert_eq!(command(&words), line_break_notice("t\n"));
        assert_eq!(
            next_line(&words),
            format!("next: none ({})", line_break_notice("t\n"))
        );
        assert_eq!(
            also_line(&words),
            format!("also: {}", line_break_notice("t\n"))
        );
        let left = PrintedCommand::new("printf", &["%s", "a\nb"]);
        let right = PrintedCommand::wefton(&["review", "integrate"]);
        assert!(left.to_sh().contains("$(printf"), "{}", left.to_sh());
        let refused = PrintedCommand::wefton(&["task", "show"]).arg("t\n");
        assert_eq!(
            PrintedCommand::pipeline(&[&right, &refused]),
            line_break_notice("t\n")
        );
    }

    #[test]
    fn powershell_quoting_table() {
        // (value, force, expected)
        let cases = [
            ("plain", false, "plain"),
            ("a b", false, "'a b'"),
            ("it's", false, "'it''s'"),
            ("it's", true, "'it''s'"),
            ("@items", false, "'@items'"),
            ("-p; touch x", false, "'-p; touch x'"),
            ("$(touch x)", false, "'$(touch x)'"),
            ("a`b", false, "'a`b'"),
            ("a\"b", false, "'a\"b'"),
            ("", false, "''"),
            ("<answer>", false, "'<answer>'"),
        ];
        for (value, force, expected) in cases {
            assert_eq!(quote_powershell(value, force), expected, "{value:?}");
        }
        // Hidden characters join as codes on PowerShell and as octal on
        // POSIX shells; both run with exactly the true value.
        assert_eq!(
            quote_powershell("a\nb", false),
            "('a' + [char]0x000A + 'b')"
        );
        for &(low, high) in super::FORMAT_CODEPOINTS {
            for code in [low, low + (high - low) / 2, high] {
                let mark = char::from_u32(code).unwrap();
                let value = format!("a{mark}b");
                let powershell = quote_powershell(&value, false);
                assert!(
                    powershell.starts_with("('a' + [char]"),
                    "{value:?} -> {powershell:?}"
                );
                assert!(!quote_posix(&value, false).contains(mark), "{value:?}");
            }
        }
        let command = PrintedCommand::wefton(&["message", "send"])
            .arg("a'b")
            .flag("project", "-p; x")
            .flag("actor", "@me");
        assert_eq!(
            command.to_powershell(),
            "wefton message send 'a''b' --project='-p; x' --actor '@me'"
        );
    }

    #[test]
    fn data_dir_follows_the_flag() {
        assert_eq!(
            data_dir_args(std::path::Path::new("/tmp/d"), "flag"),
            vec!["--data-dir".to_string(), "/tmp/d".to_string()]
        );
        assert!(data_dir_args(std::path::Path::new("/tmp/d"), "default").is_empty());
        assert!(data_dir_args(std::path::Path::new("/tmp/d"), "env").is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn bytes_quote_valid_utf8_like_strings_and_invalid_bytes_as_octal() {
        use std::os::unix::ffi::OsStrExt;
        // Valid UTF-8 renders exactly as quote_posix, hidden or not.
        assert_eq!(quote_posix_bytes(b"/tmp/data"), "/tmp/data");
        assert_eq!(quote_posix_bytes("it's".as_bytes()), "'it'\\''s'");
        assert_eq!(
            quote_posix_bytes("a\x07b".as_bytes()),
            quote_posix("a\x07b", false)
        );
        // Every byte outside valid UTF-8 shows as octal; the shell
        // runs the exact true bytes (the uninstall test types the real
        // delete command for a non-UTF8 folder).
        assert_eq!(
            quote_posix_bytes(b"my-\xff-data"),
            "\"$(printf 'my-\\377-data')\""
        );
        // A trailing line break has no single-line form, as with strings.
        assert!(quote_posix_bytes(b"/tmp/d\n").contains("line break"));
        // arg_bytes carries raw bytes through the printed-command type.
        let word = std::ffi::OsStr::from_bytes(b"my-\xff-data");
        let line = PrintedCommand::new("rm", &["-rf"]).dash().arg_bytes(word);
        assert_eq!(line.to_sh(), "rm -rf -- \"$(printf 'my-\\377-data')\"");
    }
}

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::time::Duration;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn help_text() -> String {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("WEFTON_DATA_DIR", root.join("data"))
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root)
        .args(["--help"]);
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("execute wefton --help: {error}"));
    assert_eq!(
        output.status.code(),
        Some(0),
        "wefton --help failed: {}",
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn command_words(line: &str) -> Vec<String> {
    let line = line.split(" / ").next().unwrap_or(line);
    let mut words = Vec::new();
    for token in line.split_whitespace() {
        let word = token;
        if word.is_empty()
            || word.starts_with('-')
            || word.starts_with('<')
            || word.starts_with('[')
            || word.contains('=')
            || !word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        {
            break;
        }
        words.push(word.to_owned());
    }
    words
}

fn registered_prefixes(help: &str) -> Vec<Vec<String>> {
    let mut prefixes = Vec::new();
    for line in help.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("Usage:") || line.starts_with("用法") {
            continue;
        }
        let words = command_words(line);
        if !words.is_empty() {
            prefixes.push(words);
        }
    }
    prefixes
}

fn documented_commands(text: &str) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("`wefton ") {
        let after = &rest[start + "`wefton ".len()..];
        let Some(end) = after.find('`') else { break };
        let inner = &after[..end];
        commands.push(command_words(&format!("wefton {inner}")));
        rest = &after[end + 1..];
    }
    commands.retain(|words| words.len() > 1 || words.first().is_none_or(|_| false));
    commands
}

#[test]
fn install_docs_commands_exist_in_cli_registry() {
    let root = workspace_root();
    let text = std::fs::read_to_string(root.join("INSTALL_FOR_AGENTS.md"))
        .expect("read INSTALL_FOR_AGENTS.md");
    let help = help_text();
    let registered = registered_prefixes(&help);
    assert!(
        !registered.is_empty(),
        "wefton --help printed no command lines:\n{help}"
    );
    let commands = documented_commands(&text);
    assert!(
        commands.len() >= 5,
        "expected several documented wefton commands, extracted {}",
        commands.len()
    );
    for words in &commands {
        let wanted = &words[1..];
        if wanted.is_empty() {
            continue;
        }
        if wanted.len() == 1 && (wanted[0] == "--help" || wanted[0] == "-h") {
            continue;
        }
        // A verb of `setup`: the general help lists only `setup` itself, and
        // `printed_commands` runs the verb in its `--check` form.
        if wanted == ["setup", "fetch"] {
            continue;
        }
        assert!(
            registered.iter().any(|prefix| prefix == wanted),
            "INSTALL_FOR_AGENTS.md documents `wefton {}` but wefton --help has no such command; \
             registered commands: {registered:?}",
            wanted.join(" ")
        );
    }
    assert!(
        !text.contains("coming in this release"),
        "INSTALL_FOR_AGENTS.md still promises commands as 'coming in this release'"
    );
}

/// The guide is short, is one language, goes on to the first real task, and
/// teaches a wait that fits the time limit of a shell tool.
#[test]
fn install_guide_is_short_and_ends_with_the_first_task() {
    let text = std::fs::read_to_string(workspace_root().join("INSTALL_FOR_AGENTS.md"))
        .expect("read INSTALL_FOR_AGENTS.md");
    assert!(text.lines().count() <= 60, "{} lines", text.lines().count());
    assert!(text.is_ascii(), "the guide for agents is English only");
    let mut at = 0;
    for step in [
        "sha256sum --check --strict -",
        "wefton setup --json",
        "wefton setup fetch --runtime ",
        "wefton login codex",
        "wefton status --json",
        "wefton guide",
        "--timeout 540",
        "the verdict of the reviewer and the commit",
    ] {
        let found = text[at..]
            .find(step)
            .unwrap_or_else(|| panic!("{step:?} is missing or out of order"));
        at += found;
    }
    assert_eq!(
        text.matches("--data-dir").count(),
        1,
        "one sentence about another data folder, not a flag on every line"
    );
}

#[test]
fn readme_no_longer_calls_appcontainer_the_fallback() {
    let root = workspace_root();
    let en = std::fs::read_to_string(root.join("docs/windows.md")).expect("read docs/windows.md");
    for old in [
        "(AppContainer on Windows builds without MXC)",
        "AppContainer on Windows builds without MXC",
    ] {
        assert!(
            !en.contains(old),
            "docs/windows.md still calls AppContainer the no-MXC fallback"
        );
    }
    for line in en.lines() {
        if line.contains("AppContainer") {
            let lower = line.to_ascii_lowercase();
            assert!(
                !lower.contains("without mxc")
                    && (!lower.contains("fallback")
                        || lower.contains("not a fallback")
                        || lower.contains("not the fallback")
                        || lower.contains("reject")),
                "docs/windows.md AppContainer line still reads as a fallback: {line}"
            );
        }
    }
    assert!(
        en.contains("restricted token"),
        "docs/windows.md must name the restricted-token base"
    );
    assert!(
        en.contains("MXC ProcessContainer is optional"),
        "docs/windows.md must call MXC optional"
    );
    let zh = std::fs::read_to_string(root.join("docs/windows.zh-TW.md"))
        .expect("read docs/windows.zh-TW.md");
    assert!(
        !zh.contains("沒有 MXC 的 Windows 版本改用 AppContainer"),
        "docs/windows.zh-TW.md still calls AppContainer the no-MXC fallback"
    );
}

/// What the documents tell a person's agent is there: `login`, `settings`
/// and `models list` are shipped, so the documents name them.
#[test]
fn install_docs_name_the_shipped_login_settings_and_models_commands() {
    for file in ["docs/settings.md", "docs/settings.zh-TW.md"] {
        let text = std::fs::read_to_string(workspace_root().join(file))
            .unwrap_or_else(|error| panic!("read {file}: {error}"));
        for command in [
            "wefton settings show",
            "wefton settings set",
            "wefton models list",
            "wefton setup fetch --runtime",
        ] {
            assert!(text.contains(command), "{file} never names `{command}`");
        }
    }
    for file in ["README.md", "README.zh-TW.md"] {
        let text = std::fs::read_to_string(workspace_root().join(file))
            .unwrap_or_else(|error| panic!("read {file}: {error}"));
        assert!(text.contains("wefton login codex"), "{file}");
        assert!(
            !text.contains("coming in this release"),
            "{file} still marks install steps as coming in this release"
        );
    }
}

fn catalog_routes() -> Vec<Vec<String>> {
    wefton_feature_ports::commands::flags::INSTALLED_ROUTES
        .iter()
        .map(|(route, _)| route.split_whitespace().map(str::to_owned).collect())
        .collect()
}

/// Leading command words of a documentation phrase: backticked spans such as
/// `wefton login codex`, `settings show` or `login <runtime>`. Placeholders,
/// flags and values end the words.
fn phrase_words(phrase: &str) -> Vec<String> {
    let phrase = phrase
        .strip_prefix("wefton.cmd ")
        .or_else(|| phrase.strip_prefix("wefton "))
        .unwrap_or(phrase);
    let mut words = Vec::new();
    for token in phrase.split_whitespace() {
        let clean = token.trim_matches(|c| {
            c == '`' || c == '"' || c == '\'' || c == ',' || c == '.' || c == ';' || c == ':'
        });
        if clean.is_empty()
            || clean.starts_with(['-', '<', '[', '(', '$', '~', '/'])
            || clean.contains(['=', '|', '/', '>', '*'])
            || !clean
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        {
            break;
        }
        words.push(clean.to_owned());
    }
    words
}

/// A claimed phrase denies a shipped command when it is exactly a catalog
/// route (`settings show`) or a whole group of routes (`login` denies every
/// `login <tool>`). A longer phrase under a shipped parent (`setup detect`
/// under `setup`) denies only that subcommand, which the catalog never had.
fn denies_shipped(words: &[String], routes: &[Vec<String>]) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    routes.iter().find_map(|route| {
        (route == words || route.len() > words.len() && route.starts_with(words))
            .then(|| route.join(" "))
    })
}

/// Backticked spans with their byte offset in the line.
fn backticked_spans(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut offset = 0;
    for (index, part) in line.split('`').enumerate() {
        if index % 2 == 1 {
            out.push((offset, part));
        }
        offset += part.len() + 1;
    }
    out
}

/// The bare word before "command"/"指令" at `at`: "no global settings
/// command" denies `settings`, "沒有獨立的 models 指令" denies `models`.
fn bare_command_word(line: &str, at: usize) -> Option<String> {
    let before = line[..at].trim_end();
    let word: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    (!word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'))
    .then_some(word)
}

/// A denial that lists names ("no such commands exist: `a`, `b`") points
/// at every backticked name after it in the clause, however far.
const LIST_DENIAL_MARKERS: &[&str] = &[
    "no such command",
    "no such commands",
    "do not exist",
    "does not exist",
    "does not ship",
    "Not shipped",
    "not shipped",
    "未提供",
    "不是指令",
    "它們不是指令",
];

/// Any other denial ("There is no global settings command") points only
/// at a mention in the same breath: nothing but adjectives between the
/// marker and the command.
const PROXIMITY_DENIAL_MARKERS: &[&str] = &[
    "do not offer",
    "does not offer",
    "There is no",
    "There are no",
    "has no",
    "have no",
    "not wefton command",
    "not a wefton command",
    "沒有",
    "不提供",
];

/// Byte offsets where a denial marker starts in the clause.
fn denial_offsets(clause: &str, markers: &[&str]) -> Vec<usize> {
    let mut out = Vec::new();
    for marker in markers {
        let mut rest = clause;
        let mut base = 0;
        while let Some(at) = rest.find(marker) {
            out.push(base + at);
            base += at + marker.len();
            rest = &clause[base..];
        }
    }
    out.sort_unstable();
    out
}

/// The denial points at the mention only when the words between them are
/// bare adjectives: any clause boundary, parenthesis or quote in between
/// means the denial is about something else on the line. (A span's own
/// opening backtick sits right before the mention and does not count.)
fn clean_between(clause: &str, denial: usize, mention: usize) -> bool {
    !clause[denial..mention].trim_end_matches('`').contains([
        ',', '，', ';', '；', '.', '。', ':', '：', '(', ')', '（', '）', '|', '`',
    ])
}

/// A denial scoped to one platform ("Windows builds do not offer ...")
/// tells a platform truth, not that the command does not exist; the Windows
/// catalog tests pin those separately. Scoping is positional: only a
/// platform marker before the denial scopes it, so an unscoped denial
/// earlier in the same line still fails.
fn platform_offsets(line: &str) -> Vec<usize> {
    const MARKERS: &[&str] = &[
        "Windows",
        "windows",
        "Linux-only",
        "Linux only",
        "僅支援",
        "僅 Linux",
        "僅Linux",
        "在 Windows",
    ];
    let mut out = Vec::new();
    for marker in MARKERS {
        let mut rest = line;
        let mut base = 0;
        while let Some(at) = rest.find(marker) {
            out.push(base + at);
            base += at + marker.len();
            rest = &line[base..];
        }
    }
    out.sort_unstable();
    out
}

/// One sentence: denials point only inside their own sentence, so a true
/// sentence later in a long line ("admits it the same way `setup
/// --runtime-binary` does") never fails on an earlier denial.
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (index, _) in line.char_indices() {
        let end = &line[index..];
        let stop = if end.starts_with(". ") || end.starts_with("? ") || end.starts_with("! ") {
            Some(index + 1)
        } else if end.starts_with("。") || end.starts_with("；") {
            Some(index + end.chars().next().unwrap().len_utf8())
        } else if end.starts_with("; ") {
            Some(index + 1)
        } else {
            None
        };
        if let Some(stop) = stop {
            out.push(&line[start..stop]);
            start = stop;
        }
    }
    if start < line.len() {
        out.push(&line[start..]);
    }
    out
}

/// Fails when any document says of a catalog command that
/// it does not exist.
#[test]
fn no_document_denies_a_shipped_command() {
    let routes = catalog_routes();
    assert!(!routes.is_empty());
    for path in documents() {
        let file = path.display().to_string();
        let text = std::fs::read_to_string(&path).expect("read document");
        for (number, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l)) {
            for sentence in sentences(line) {
                check_sentence(&routes, &file, number, sentence, line);
                check_denial_after(&routes, &file, number, sentence, line);
            }
        }
    }
}

/// Every Markdown document at the top of the tree and under `docs/`.
fn documents() -> Vec<std::path::PathBuf> {
    let root = workspace_root();
    let mut out = Vec::new();
    let mut folders = vec![(root.join("docs"), true), (root, false)];
    while let Some((folder, deeper)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).expect("read document folder") {
            let path = entry.expect("document entry").path();
            if path.is_dir() {
                if deeper {
                    folders.push((path, true));
                }
            } else if path.extension().is_some_and(|ext| ext == "md") {
                out.push(path);
            }
        }
    }
    assert!(out.len() > 3, "documents found: {out:?}");
    out
}

/// The denial that follows the name: "`settings show` does not exist".
fn check_denial_after(
    routes: &[Vec<String>],
    file: &str,
    number: usize,
    sentence: &str,
    line: &str,
) {
    const MARKERS: &[&str] = &[
        "does not exist",
        "do not exist",
        "is not shipped",
        "is not available",
        "is not a command",
        "不存在",
        "尚未提供",
        "未提供",
        "不是指令",
    ];
    if !platform_offsets(sentence).is_empty() {
        return;
    }
    for (at, span) in backticked_spans(sentence) {
        let after = sentence[at + span.len()..]
            .trim_start_matches('`')
            .trim_start();
        if MARKERS.iter().any(|marker| after.starts_with(marker))
            && let Some(denied) = denies_shipped(&phrase_words(span), routes)
        {
            panic!("{file}:{number} denies `{span}` but the catalog ships `{denied}`: {line}");
        }
    }
}

fn check_sentence(routes: &[Vec<String>], file: &str, number: usize, sentence: &str, line: &str) {
    let platforms = platform_offsets(sentence);
    let unscoped = |denials: Vec<usize>| {
        denials
            .into_iter()
            .filter(|denial| !platforms.iter().any(|scope| *scope < *denial))
            .collect::<Vec<_>>()
    };
    let lists = unscoped(denial_offsets(sentence, LIST_DENIAL_MARKERS));
    let nearby = unscoped(denial_offsets(sentence, PROXIMITY_DENIAL_MARKERS));
    if lists.is_empty() && nearby.is_empty() {
        return;
    }
    // Only what a denial marker points at: a true phrase that merely
    // shares the clause must not fail.
    let listed_at = |at: usize| lists.iter().any(|denial| *denial < at);
    let near_at = |at: usize| {
        nearby
            .iter()
            .any(|denial| *denial < at && clean_between(sentence, *denial, at))
    };
    for (at, span) in backticked_spans(sentence) {
        if !listed_at(at) && !near_at(at) {
            continue;
        }
        let words = phrase_words(span);
        if let Some(denied) = denies_shipped(&words, routes) {
            panic!("{file}:{number} denies `{span}` but the catalog ships `{denied}`: {line}");
        }
    }
    for marker in ["command", "指令"] {
        let mut rest = sentence;
        let mut offset = 0;
        while let Some(at) = rest.find(marker) {
            let absolute = offset + at;
            if near_at(absolute)
                && let Some(word) = bare_command_word(sentence, absolute)
            {
                let words = vec![word.clone()];
                if let Some(denied) = denies_shipped(&words, routes) {
                    panic!(
                        "{file}:{number} denies `{word} {marker}` but the catalog ships `{denied}`: {line}"
                    );
                }
            }
            offset += at + marker.len();
            rest = &sentence[offset..];
        }
    }
}

/// Both quick starts show a copyable installer and link to verification in that language.
#[test]
fn install_docs_zh_tw_download_step_matches_english() {
    let root = workspace_root();
    for suffix in ["", ".zh-TW"] {
        let file = format!("README{suffix}.md");
        let text = std::fs::read_to_string(root.join(&file)).unwrap();
        let command = r#"(cd "$(mktemp -d)" &&
  U=https://github.com/alieuidsh/wefton/releases/latest/download &&
  curl -fsSLO "$U/install.sh" && curl -fsSLO "$U/SHA256SUMS" &&
  sha256sum --check --ignore-missing SHA256SUMS &&
  sh install.sh)"#;
        assert!(text.contains(&format!("```sh\n{command}\n```")), "{file}");
        assert!(
            text.contains(&format!("](docs/release-verification{suffix}.md)")),
            "{file}"
        );
    }
    let guide = std::fs::read_to_string(root.join("INSTALL_FOR_AGENTS.md")).unwrap();
    assert!(guide.contains(r#"sh install.sh --archive "$A" --sums SHA256SUMS"#));
}

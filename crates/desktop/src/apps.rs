//! Installed graphical programs: resolve one `--app` word to the program it names.
//!
//! A single bare word (`nemo`, `Nemo`, `Files`) is a program name, not
//! argv: it is looked up in the system's `.desktop` entries by display
//! name, localized display names, desktop file name, and the base name of
//! the `Exec` program, ignoring case. An exact (case-sensitive) match
//! wins; several equal matches refuse and name them all, so nothing
//! starts by guesswork. Anything with more words, or a slash, stays argv
//! and spawns exactly as before.
use std::path::{Path, PathBuf};

/// System application folders, in lookup order: local programs shadow
/// the distribution's, as with `XDG_DATA_DIRS`.
const APPS_DIRS: [&str; 2] = ["/usr/local/share/applications", "/usr/share/applications"];

/// Fixture folder for the sandboxed desktop tests.
#[cfg(any(test, feature = "test-runtime"))]
const APPS_DIR_ENV: &str = "WEFTON_TEST_DESKTOP_APPS_DIR";

/// Largest `.desktop` file read: entries are small text, a larger file is
/// foreign and skipped.
const ENTRY_FILE_CAP: u64 = 64 * 1024;
/// Longest single value kept (`Name`, `Exec`); longer values skip the entry.
const VALUE_CAP: usize = 512;
/// Localized names kept per entry.
const LOCALES_CAP: usize = 512;
/// Entries read across all folders; reading stops after.
const ENTRIES_CAP: usize = 2048;
/// Program names shown in the available list; more read as `(+N more)`.
const LISTED_CAP: usize = 64;

/// One launchable `.desktop` entry: the names that find it and the argv
/// that starts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Desktop file stem (`nemo` for `nemo.desktop`).
    pub stem: String,
    /// Display name (`Name=`).
    pub name: String,
    /// Localized display names (`Name[xx]=`).
    pub local_names: Vec<String>,
    /// Launch argv from `Exec=` (field codes dropped).
    pub argv: Vec<String>,
}

impl AppEntry {
    /// The word that starts this program: the base name of its executable.
    pub fn start_word(&self) -> &str {
        self.argv
            .first()
            .and_then(|program| program.rsplit('/').next())
            .unwrap_or_default()
    }

    /// Every name that finds this entry (`primary` includes `Exec` only with no extra args).
    fn keys(&self, primary: bool) -> impl Iterator<Item = &str> {
        let exec = (!primary || self.argv.len() == 1).then(|| self.start_word());
        [self.name.as_str(), self.stem.as_str()]
            .into_iter()
            .chain(self.local_names.iter().map(String::as_str))
            .chain(exec)
    }
}

/// What one program word resolved to: launch argv, the equal matches (all
/// named, none started), or the words that start the installed programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Found(Vec<String>),
    Ambiguous(Vec<AppEntry>),
    NotFound(Vec<String>),
}

/// Resolve `query`: exact wins over case-insensitive; primary keys win over shared `Exec`.
pub fn resolve(entries: &[AppEntry], query: &str) -> Resolution {
    let folded = query.to_lowercase();
    let hits = [(true, true), (true, false), (false, true), (false, false)]
        .into_iter()
        .find_map(|(exact, primary)| {
            let hit = |k: &str| k == query || (!exact && k.to_lowercase() == folded);
            let h: Vec<_> = entries
                .iter()
                .filter(|e| e.keys(primary).any(hit))
                .cloned()
                .collect();
            (!h.is_empty()).then_some(h)
        })
        .unwrap_or_default();
    match hits.as_slice() {
        [] => Resolution::NotFound(available(entries)),
        [one] => Resolution::Found(one.argv.clone()),
        _ => Resolution::Ambiguous(hits),
    }
}

/// Launch word: `Exec` base name when unique (or lone bare-command), else file stem.
fn launch_word<'a>(entries: &[AppEntry], entry: &'a AppEntry) -> &'a str {
    let word = entry.start_word();
    let (n, bare) = entries
        .iter()
        .filter(|e| e.start_word().eq_ignore_ascii_case(word))
        .fold((0, 0), |(n, b), e| {
            (n + 1, b + usize::from(e.argv.len() == 1))
        });
    if n <= 1 || (entry.argv.len() == 1 && bare == 1) {
        word
    } else {
        &entry.stem
    }
}

/// The words that start the installed programs, sorted and deduplicated.
fn available(entries: &[AppEntry]) -> Vec<String> {
    let mut words: Vec<String> = entries
        .iter()
        .map(|entry| launch_word(entries, entry).to_owned())
        .filter(|word| !word.is_empty())
        .collect();
    words.sort();
    words.dedup();
    words
}

/// The installed programs: the system folders, or the test override when set.
pub fn load_entries() -> Vec<AppEntry> {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Ok(dir) = std::env::var(APPS_DIR_ENV)
        && !dir.is_empty()
    {
        return load_entries_in(&[PathBuf::from(dir)]);
    }
    load_entries_in(&APPS_DIRS.map(PathBuf::from))
}

/// The launchable entries below `dirs`: every `.desktop` file with a
/// display name and a usable `Exec`, sorted by file name so resolution
/// and listings are stable whatever order the directories read in. A
/// file shadowed by the same name in an earlier folder reads once.
pub fn load_entries_in(dirs: &[PathBuf]) -> Vec<AppEntry> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut found: Vec<(String, AppEntry)> = Vec::new();
    'dirs: for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in read.filter_map(Result::ok) {
            if found.len() >= ENTRIES_CAP {
                break 'dirs;
            }
            let file = entry.file_name().to_string_lossy().into_owned();
            if !file.ends_with(".desktop") || !seen.insert(file.clone()) {
                continue;
            }
            let stem = file.trim_end_matches(".desktop").to_owned();
            if stem.is_empty() {
                continue;
            }
            if let Some(parsed) = parse_entry_file(&dir.join(&file), &stem) {
                found.push((file, parsed));
            }
        }
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found.into_iter().map(|(_, entry)| entry).collect()
}

/// Parse one desktop file: the `[Desktop Entry]` section's `Name`,
/// `Name[xx]`, and `Exec`. Anything else (another section, a missing or
/// unusable `Exec`, an unreadable or oversized or non-UTF-8 file) skips
/// the entry: only startable programs resolve.
fn parse_entry_file(path: &Path, stem: &str) -> Option<AppEntry> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(ENTRY_FILE_CAP + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > ENTRY_FILE_CAP {
        return None;
    }
    parse_entry_bytes(stem, &bytes)
}

fn parse_entry_bytes(stem: &str, bytes: &[u8]) -> Option<AppEntry> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut section = "";
    let mut name: Option<String> = None;
    let mut local_names: Vec<String> = Vec::new();
    let mut exec: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            section = if line == "[Desktop Entry]" { "app" } else { "" };
            continue;
        }
        if section != "app" {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.len() > VALUE_CAP {
            continue;
        }
        if ((key == "NoDisplay" || key == "Hidden") && value.eq_ignore_ascii_case("true"))
            || (key == "Type" && value != "Application")
        {
            return None;
        }
        if key == "Name" && name.is_none() && !value.is_empty() {
            name = Some(value.to_owned());
        } else if key.starts_with("Name[")
            && key.ends_with(']')
            && local_names.len() < LOCALES_CAP
            && !value.is_empty()
        {
            local_names.push(value.to_owned());
        } else if key == "Exec" && exec.is_none() && !value.is_empty() {
            exec = Some(value.to_owned());
        }
    }
    let argv = split_exec(exec.as_deref()?);
    if argv.is_empty() || argv[0].rsplit('/').next().is_none_or(str::is_empty) {
        return None;
    }
    Some(AppEntry {
        stem: stem.to_owned(),
        name: name?,
        local_names,
        argv,
    })
}

/// Split an `Exec` value into argv: spaces separate, double quotes group,
/// a backslash escapes the next byte, and a lone field code (`%U`, `%F`,
/// and the rest) is dropped. `%%` stays a literal percent. Byte-wise:
/// the ASCII separators never split a multibyte character.
fn split_exec(line: &str) -> Vec<String> {
    fn push_word(word: &mut Vec<u8>, argv: &mut Vec<String>) {
        if !word.is_empty() {
            argv.push(String::from_utf8_lossy(word).into_owned());
            word.clear();
        }
    }
    let mut argv = Vec::new();
    let mut word: Vec<u8> = Vec::new();
    let mut quoted = false;
    let mut bytes = line.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' => {
                if let Some(next) = bytes.next() {
                    word.push(next);
                }
            }
            b'"' => quoted = !quoted,
            b' ' | b'\t' if !quoted => push_word(&mut word, &mut argv),
            _ => word.push(byte),
        }
    }
    push_word(&mut word, &mut argv);
    argv.into_iter()
        .filter(|word| !is_field_code(word))
        .map(|word| word.replace("%%", "%"))
        .collect()
}

/// A lone `Exec` field code: `%` plus one ASCII letter.
fn is_field_code(word: &str) -> bool {
    let code = word.as_bytes();
    code.len() == 2 && code[0] == b'%' && code[1].is_ascii_alphabetic()
}

/// Resolve one `--app` line: a single bare word is a program name; a
/// longer line whose program is not runnable and holds no slash is tried
/// as a spaced display name before it spawns as argv (so `PCMan File
/// Manager` finds its entry while `python3 panel.py` stays argv).
/// Everything else spawns exactly as given.
pub fn resolve_app(
    line: &str,
    argv: Vec<String>,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    resolve_app_in(&load_entries(), &path_dirs(), line, argv)
}

fn resolve_app_in(
    entries: &[AppEntry],
    path_dirs: &[PathBuf],
    line: &str,
    argv: Vec<String>,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    match argv.as_slice() {
        [word] if !word.contains('/') => resolve_word_in(entries, path_dirs, word),
        _ if argv.len() > 1
            && !argv[0].contains('/')
            && runnable_in(path_dirs, &argv[0]).is_none() =>
        {
            match resolve(entries, line) {
                Resolution::Found(found) => Ok(found),
                Resolution::Ambiguous(hits) => Err(crate::messages::app_ambiguous(
                    line,
                    &render_matches(entries, &hits),
                )),
                Resolution::NotFound(_) => Ok(argv),
            }
        }
        _ => Ok(argv),
    }
}

/// Resolve one bare `--app` word: the installed program it names, or —
/// when no entry matches — the word itself when it runs from `PATH`
/// (today's plain binaries keep spawning). Unknown words refuse with the
/// available programs, each shown by the word that starts it.
pub fn resolve_word(word: &str) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    resolve_word_in(&load_entries(), &path_dirs(), word)
}

fn resolve_word_in(
    entries: &[AppEntry],
    path_dirs: &[PathBuf],
    word: &str,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    match resolve(entries, word) {
        Resolution::Found(argv) => Ok(argv),
        Resolution::Ambiguous(hits) => Err(crate::messages::app_ambiguous(
            word,
            &render_matches(entries, &hits),
        )),
        Resolution::NotFound(known) => {
            if runnable_in(path_dirs, word).is_some() {
                return Ok(vec![word.to_owned()]);
            }
            Err(crate::messages::app_unknown(
                word,
                &render_available(&known),
            ))
        }
    }
}

/// The `PATH` folders searched, at most 64.
fn path_dirs() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .take(64)
        .collect()
}

/// The executable `word` names below `path_dirs`, if any. Only a bare
/// word is ever looked up; the caller keeps paths out.
fn runnable_in(path_dirs: &[PathBuf], word: &str) -> Option<PathBuf> {
    if word.is_empty() || word.len() > VALUE_CAP {
        return None;
    }
    for dir in path_dirs {
        let candidate = dir.join(word);
        if super::linux::is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Render the equal matches, each by the word that starts it and its display name.
fn render_matches(entries: &[AppEntry], hits: &[AppEntry]) -> String {
    hits.iter()
        .map(|hit| format!("{} ({})", launch_word(entries, hit), hit.name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Render at most [`LISTED_CAP`] available words, with the count of the rest.
fn render_available(known: &[String]) -> String {
    if known.len() <= LISTED_CAP {
        return known.join(", ");
    }
    format!(
        "{}, (+{} more)",
        known[..LISTED_CAP].join(", "),
        known.len() - LISTED_CAP
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file manager's entry, as shipped: found by its desktop file
    /// name, its `Exec` base name, its display name, and its localized names.
    const NEMO_ENTRY: &str = "[Desktop Entry]\n\
        Type=Application\n\
        Name=Files\n\
        Name[de]=Dateien\n\
        Name[zh_TW]=檔案\n\
        Exec=nemo %U\n";

    fn entry(stem: &str, name: &str, exec: &str) -> AppEntry {
        parse_entry_bytes(
            stem,
            format!("[Desktop Entry]\nName={name}\nExec={exec}\n").as_bytes(),
        )
        .unwrap()
    }

    fn fixture_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in files {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        dir
    }

    #[test]
    fn nemo_resolves_by_stem_exec_name_and_locale() {
        let entries = [entry("nemo", "Files", "nemo %U")];
        assert_eq!(
            resolve(&entries, "nemo"),
            Resolution::Found(vec!["nemo".into()])
        );
        assert_eq!(
            resolve(&entries, "Nemo"),
            Resolution::Found(vec!["nemo".into()])
        );
        assert_eq!(
            resolve(&entries, "Files"),
            Resolution::Found(vec!["nemo".into()])
        );
        assert_eq!(
            resolve(&entries, "files"),
            Resolution::Found(vec!["nemo".into()])
        );
        let mut de = entries[0].clone();
        de.local_names = vec!["Dateien".into()];
        assert_eq!(
            resolve(std::slice::from_ref(&de), "Dateien"),
            Resolution::Found(vec!["nemo".into()])
        );
        assert_eq!(
            resolve(std::slice::from_ref(&de), "dateien"),
            Resolution::Found(vec!["nemo".into()])
        );
    }

    #[test]
    fn an_exact_match_wins_over_folded_ones() {
        let lower = entry("tool", "tool", "/opt/tool/bin/tool");
        let upper = entry("tool2", "TOOL", "/opt/tool2/bin/tool2");
        assert_eq!(
            resolve(&[lower.clone(), upper.clone()], "tool"),
            Resolution::Found(vec!["/opt/tool/bin/tool".into()])
        );
        assert_eq!(
            resolve(&[lower.clone(), upper.clone()], "TOOL"),
            Resolution::Found(vec!["/opt/tool2/bin/tool2".into()])
        );
        // Neither spells it exactly: both count, and both are named.
        assert_eq!(
            resolve(&[lower, upper], "Tool"),
            Resolution::Ambiguous(vec![
                entry("tool", "tool", "/opt/tool/bin/tool"),
                entry("tool2", "TOOL", "/opt/tool2/bin/tool2"),
            ])
        );
    }

    #[test]
    fn equal_matches_name_them_all_and_available_shows_start_words() {
        let entries = [
            entry("nemo", "Files", "nemo %U"),
            entry("pcmanfm", "Files", "pcmanfm %U"),
        ];
        let Resolution::Ambiguous(hits) = resolve(&entries, "Files") else {
            panic!("two Files must stay ambiguous");
        };
        assert_eq!(
            render_matches(&entries, &hits),
            "nemo (Files), pcmanfm (Files)"
        );
        // The available list shows the word that starts each program:
        // executable base names, sorted — never the display names.
        let Resolution::NotFound(known) = resolve(&entries, "nosuch") else {
            panic!("unknown word must list the available programs");
        };
        assert_eq!(known, ["nemo", "pcmanfm"]);
        assert_eq!(render_available(&known), "nemo, pcmanfm");
        assert_eq!(render_available(&[]), "");
    }

    #[test]
    fn exec_splitting_drops_field_codes_and_honors_quotes() {
        assert_eq!(split_exec("nemo %U"), ["nemo"]);
        assert_eq!(split_exec("thunar %F"), ["thunar"]);
        assert_eq!(split_exec("app %f %u %i %c %k"), ["app"]);
        assert_eq!(split_exec("xterm -e top"), ["xterm", "-e", "top"]);
        assert_eq!(
            split_exec("\"/opt/my app/run\" --title \"a b\" %U"),
            ["/opt/my app/run", "--title", "a b"]
        );
        assert_eq!(split_exec("prog 100%%"), ["prog", "100%"]);
        assert_eq!(split_exec("prog 100%"), ["prog", "100%"]);
        assert!(split_exec("%U").is_empty());
        assert!(split_exec("").is_empty());
    }

    #[test]
    fn unusable_entries_are_skipped() {
        assert!(parse_entry_bytes("x", b"").is_none());
        assert!(parse_entry_bytes("x", b"[Desktop Entry]\nName=X\n").is_none());
        assert!(parse_entry_bytes("x", b"[Desktop Entry]\nExec=x\n").is_none());
        assert!(parse_entry_bytes("x", b"[Desktop Entry]\nName=X\nExec=%U\n").is_none());
        assert!(parse_entry_bytes("x", b"[Desktop Action]\nName=X\nExec=x\n").is_none());
        assert!(parse_entry_bytes("x", b"\xff\xfe invalid").is_none());
        let big = format!(
            "[Desktop Entry]\nName=X\nExec={}\n",
            "y".repeat(VALUE_CAP + 1)
        );
        assert!(parse_entry_bytes("x", big.as_bytes()).is_none());
        // An oversized file is skipped at the file level, however valid.
        let dir = fixture_dir(&[("huge.desktop", "x")]);
        let huge = format!(
            "[Desktop Entry]\nName=X\nExec=x\n#{}",
            "y".repeat(ENTRY_FILE_CAP as usize)
        );
        std::fs::write(dir.path().join("huge.desktop"), huge).unwrap();
        assert!(parse_entry_file(&dir.path().join("huge.desktop"), "huge").is_none());
        // Only the first section of that name and the first keys count.
        let two = parse_entry_bytes(
            "x",
            b"[Desktop Entry]\nName=One\nExec=one\n[Desktop Entry]\nName=Two\nExec=two\n",
        )
        .unwrap();
        assert_eq!(two.name, "One");
        assert_eq!(two.argv, ["one"]);
    }

    #[test]
    fn loading_reads_desktop_files_sorted_and_shadows_dupes() {
        let first = fixture_dir(&[
            ("nemo.desktop", NEMO_ENTRY),
            ("zzz.desktop", "[Desktop Entry]\nName=Zed\nExec=zed\n"),
            ("notes.txt", "not an entry"),
            (".desktop", "[Desktop Entry]\nName=Empty\nExec=empty\n"),
        ]);
        let second = fixture_dir(&[(
            "nemo.desktop",
            "[Desktop Entry]\nName=Shadowed\nExec=shadowed\n",
        )]);
        let entries = load_entries_in(&[first.path().to_path_buf(), second.path().to_path_buf()]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].stem, "nemo");
        assert_eq!(entries[0].name, "Files");
        assert_eq!(entries[0].local_names, ["Dateien", "檔案"]);
        assert_eq!(entries[0].argv, ["nemo"]);
        assert_eq!(entries[1].stem, "zzz");
        // A missing folder reads as no entries, never as an error.
        assert!(load_entries_in(&[first.path().join("gone")]).is_empty());
    }

    #[test]
    fn long_available_lists_name_their_rest() {
        let known: Vec<String> = (0..LISTED_CAP + 3).map(|n| format!("app{n:02}")).collect();
        let shown = render_available(&known);
        assert!(shown.starts_with("app00"), "{shown}");
        assert!(shown.ends_with("(+3 more)"), "{shown}");
        assert!(!shown.contains("app64"), "{shown}");
    }

    /// The one test that owns [`APPS_DIR_ENV`] end to end: words resolve
    /// through the fixture folder, runnable words without an entry still
    /// spawn, and unknown words refuse with the available start words.
    #[test]
    #[cfg(debug_assertions)]
    #[allow(unsafe_code)]
    fn words_resolve_run_or_refuse_through_one_folder() {
        let dir = fixture_dir(&[
            ("nemo.desktop", NEMO_ENTRY),
            (
                "thunar.desktop",
                "[Desktop Entry]\nName=Thunar\nExec=thunar %U\n",
            ),
        ]);
        // SAFETY: no other test in this binary reads or writes this
        // variable (pure tests take explicit folders); the test build reads
        // it once per resolution.
        unsafe { std::env::set_var(APPS_DIR_ENV, dir.path()) };
        assert_eq!(resolve_word("nemo").unwrap(), ["nemo"]);
        assert_eq!(resolve_word("Nemo").unwrap(), ["nemo"]);
        assert_eq!(resolve_word("Files").unwrap(), ["nemo"]);
        // No entry, but a plain binary: spawns as before.
        assert_eq!(resolve_word("sh").unwrap(), ["sh"]);
        let error = resolve_word("nosuchprogram").unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_app_not_found".into()
            ))
        );
        assert!(
            error.message.contains("available: nemo, thunar"),
            "{}",
            error.message
        );
        assert!(!error.message.contains("Files"), "{}", error.message);
        unsafe { std::env::remove_var(APPS_DIR_ENV) };
    }

    #[test]
    fn app_lines_resolve_names_and_keep_argv() {
        use std::os::unix::fs::PermissionsExt;
        let entries = [
            entry("nemo", "Files", "nemo %U"),
            entry("pcmanfm", "PCMan File Manager", "pcmanfm %U"),
        ];
        let bin = fixture_dir(&[]);
        let prog = bin.path().join("myprog");
        std::fs::write(&prog, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dirs = [bin.path().to_path_buf()];
        let resolve = |line: &str, argv: &[&str]| {
            resolve_app_in(
                &entries,
                &dirs,
                line,
                argv.iter().map(|word| word.to_string()).collect(),
            )
        };
        // Single bare words resolve through the entries.
        assert_eq!(resolve("nemo", &["nemo"]).unwrap(), ["nemo"]);
        assert_eq!(resolve("Files", &["Files"]).unwrap(), ["nemo"]);
        // A runnable word without an entry spawns as before.
        assert_eq!(resolve("myprog", &["myprog"]).unwrap(), ["myprog"]);
        // An unknown word refuses with the available start words.
        let error = resolve("nosuch", &["nosuch"]).unwrap_err();
        assert!(
            error.message.contains("available: nemo, pcmanfm"),
            "{}",
            error.message
        );
        // A spaced display name resolves when its first word runs nothing.
        assert_eq!(
            resolve("PCMan File Manager", &["PCMan", "File", "Manager"]).unwrap(),
            ["pcmanfm"]
        );
        // A runnable program keeps its argv, however the line reads.
        assert_eq!(
            resolve("myprog --flag", &["myprog", "--flag"]).unwrap(),
            ["myprog", "--flag"]
        );
        // Unknown lines stay argv and fail at spawn, as before.
        assert_eq!(
            resolve("nosuch --flag", &["nosuch", "--flag"]).unwrap(),
            ["nosuch", "--flag"]
        );
        // Paths never resolve as names.
        assert_eq!(resolve("/bin/echo", &["/bin/echo"]).unwrap(), ["/bin/echo"]);
        assert_eq!(
            resolve("./run me", &["./run", "me"]).unwrap(),
            ["./run", "me"]
        );
    }

    #[test]
    fn spaced_names_stay_ambiguous_like_single_words() {
        let entries = [entry("a1", "Twin App", "a1"), entry("a2", "Twin App", "a2")];
        let error = resolve_app_in(
            &entries,
            &[],
            "Twin App",
            ["Twin".to_owned(), "App".to_owned()].to_vec(),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_app_ambiguous".into()
            ))
        );
        assert!(
            error.message.contains("matches several programs"),
            "{}",
            error.message
        );
        assert!(error.message.contains("a1 (Twin App)"), "{}", error.message);
        assert!(error.message.contains("a2 (Twin App)"), "{}", error.message);
    }

    #[test]
    fn ambiguous_words_refuse_and_name_every_match() {
        let dir = fixture_dir(&[
            ("nemo.desktop", NEMO_ENTRY),
            (
                "pcmanfm.desktop",
                "[Desktop Entry]\nName=Files\nExec=pcmanfm %U\n",
            ),
        ]);
        // Through the pure shape (the override-owning test above covers
        // the env path): two equal matches refuse, and the refusal names
        // both with the word that starts each.
        let entries = load_entries_in(&[dir.path().to_path_buf()]);
        let Resolution::Ambiguous(hits) = resolve(&entries, "Files") else {
            panic!("two Files must stay ambiguous");
        };
        let error = crate::messages::app_ambiguous("Files", &render_matches(&entries, &hits));
        assert!(error.message.contains("nemo (Files)"), "{}", error.message);
        assert!(
            error.message.contains("pcmanfm (Files)"),
            "{}",
            error.message
        );
    }

    #[test]
    fn multi_entry_exec_prefers_primary_and_disambiguates_stems() {
        let thunar = [
            entry("thunar", "Thunar File Manager", "thunar %U"),
            entry(
                "thunar-bulk-rename",
                "Bulk Rename",
                "thunar --bulk-rename %F",
            ),
        ];
        assert_eq!(
            resolve(&thunar, "thunar"),
            Resolution::Found(vec!["thunar".into()])
        );
        assert_eq!(
            resolve(&thunar, "Thunar"),
            Resolution::Found(vec!["thunar".into()])
        );
        assert_eq!(
            resolve(&thunar, "Bulk Rename"),
            Resolution::Found(vec!["thunar".into(), "--bulk-rename".into()])
        );
        assert_eq!(
            resolve(&thunar, "thunar-bulk-rename"),
            Resolution::Found(vec!["thunar".into(), "--bulk-rename".into()])
        );
        assert_eq!(available(&thunar), ["thunar", "thunar-bulk-rename"]);

        let pcmanfm = [
            entry("pcmanfm", "PCMan File Manager", "pcmanfm %U"),
            entry(
                "pcmanfm-desktop-pref",
                "Desktop Preferences",
                "pcmanfm --desktop-pref",
            ),
        ];
        assert_eq!(
            resolve(&pcmanfm, "pcmanfm"),
            Resolution::Found(vec!["pcmanfm".into()])
        );

        let lo_suite = [
            entry("libreoffice-startcenter", "LibreOffice", "libreoffice %U"),
            entry(
                "libreoffice-writer",
                "LibreOffice Writer",
                "libreoffice --writer %U",
            ),
            entry(
                "libreoffice-calc",
                "LibreOffice Calc",
                "libreoffice --calc %U",
            ),
        ];
        assert_eq!(
            resolve(&lo_suite, "libreoffice"),
            Resolution::Found(vec!["libreoffice".into()])
        );
        assert_eq!(
            resolve(&lo_suite, "LibreOffice"),
            Resolution::Found(vec!["libreoffice".into()])
        );
        assert_eq!(
            resolve(&lo_suite, "LibreOffice Writer"),
            Resolution::Found(vec!["libreoffice".into(), "--writer".into()])
        );
        assert_eq!(
            resolve(&lo_suite, "libreoffice-writer"),
            Resolution::Found(vec!["libreoffice".into(), "--writer".into()])
        );
        assert_eq!(
            available(&lo_suite),
            ["libreoffice", "libreoffice-calc", "libreoffice-writer"]
        );

        let lo_no_start = [
            entry(
                "libreoffice-writer",
                "LibreOffice Writer",
                "libreoffice --writer %U",
            ),
            entry(
                "libreoffice-calc",
                "LibreOffice Calc",
                "libreoffice --calc %U",
            ),
        ];
        let error = resolve_word_in(&lo_no_start, &[], "libreoffice").unwrap_err();
        assert!(
            error.message.contains(
                "libreoffice-writer (LibreOffice Writer), libreoffice-calc (LibreOffice Calc)"
            ),
            "{}",
            error.message
        );

        let gnumeric = [entry(
            "org.gnumeric.gnumeric",
            "Spreadsheet",
            "gnumeric --name org.gnumeric.gnumeric %U",
        )];
        assert_eq!(
            resolve(&gnumeric, "gnumeric"),
            Resolution::Found(vec![
                "gnumeric".into(),
                "--name".into(),
                "org.gnumeric.gnumeric".into()
            ])
        );
    }

    #[test]
    fn hidden_nodisplay_and_non_application_entries_are_skipped() {
        assert!(
            parse_entry_bytes(
                "org.xfce.mousepad-settings",
                b"[Desktop Entry]\nType=Application\nName=Text Editor Settings\nExec=mousepad --preferences\nNoDisplay=true\n"
            )
            .is_none()
        );
        assert!(
            parse_entry_bytes(
                "xdg-desktop-portal-gtk",
                b"[Desktop Entry]\nType=Application\nName=Portal\nExec=/usr/libexec/xdg-desktop-portal-gtk\nNoDisplay=true\n"
            )
            .is_none()
        );
        assert!(
            parse_entry_bytes(
                "hidden-app",
                b"[Desktop Entry]\nType=Application\nName=Hidden\nExec=hidden\nHidden=true\n"
            )
            .is_none()
        );
        assert!(
            parse_entry_bytes(
                "link-entry",
                b"[Desktop Entry]\nType=Link\nName=Docs\nExec=xdg-open https://example.com\n"
            )
            .is_none()
        );
        assert!(
            parse_entry_bytes(
                "dir-entry",
                b"[Desktop Entry]\nType=Directory\nName=Dir\nExec=true\n"
            )
            .is_none()
        );
        assert!(
            parse_entry_bytes(
                "visible-app",
                b"[Desktop Entry]\nType=Application\nName=Visible\nExec=visible\nNoDisplay=false\n"
            )
            .is_some()
        );
    }

    #[test]
    fn localized_names_past_sixty_four_still_resolve() {
        let mut body =
            String::from("[Desktop Entry]\nType=Application\nName=Thunar\nExec=thunar %U\n");
        for i in 0..80 {
            if i == 70 {
                body.push_str("Name[zh_TW]=Thunar 檔案管理員\n");
            } else {
                body.push_str(&format!("Name[l{i:02}]=Loc{i:02}\n"));
            }
        }
        let parsed = parse_entry_bytes("thunar", body.as_bytes()).unwrap();
        assert_eq!(
            resolve(std::slice::from_ref(&parsed), "Thunar 檔案管理員"),
            Resolution::Found(vec!["thunar".into()])
        );
    }
}

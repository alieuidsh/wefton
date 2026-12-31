#![cfg(unix)]

use wefton_foundation::next_command::{PrintedCommand, line_break_notice, needs_visible_encoding};

const SHELLS: &[&str] = &["sh", "dash", "bash"];

/// Run `line` under `shell` with a fake `wefton` that writes its arguments
/// NUL-separated, and return the argv bytes: exact for values that hold
/// line breaks too.
fn run_wefton_argv(shell: &str, line: &str) -> Vec<Vec<u8>> {
    let script = format!("wefton() {{ printf '%s\\0' \"$@\"; }}; {line}");
    let output = std::process::Command::new(shell)
        .args(["-c", &script])
        .output()
        .unwrap_or_else(|error| panic!("{shell} missing: {error}"));
    assert!(output.status.success(), "{shell} {line:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{shell} {line:?}: {output:?}");
    let mut argv: Vec<Vec<u8>> = output
        .stdout
        .split(|byte| *byte == 0)
        .map(<[u8]>::to_vec)
        .collect();
    assert_eq!(argv.pop(), Some(Vec::new()), "{shell} {line:?}");
    argv
}

/// One hidden character of every class, as numbers so none hides in source:
///
/// - controls: line feed, tab, carriage return, escape, delete, NEL (C1)
/// - format (Cf): soft hyphen, bidi marks, zero-width space and joiners,
///   word joiner, isolates, byte-order mark, annotation anchors, astral ones
/// - separators: U+2028/2029
fn hidden_samples() -> Vec<(&'static str, char)> {
    [
        ("newline", 0x000A),
        ("tab", 0x0009),
        ("cr", 0x000D),
        ("esc", 0x001B),
        ("del", 0x007F),
        ("nel", 0x0085),
        ("soft-hyphen", 0x00AD),
        ("arabic-mark", 0x061C),
        ("zwsp", 0x200B),
        ("zwnj", 0x200C),
        ("zwj", 0x200D),
        ("lrm", 0x200E),
        ("rlm", 0x200F),
        ("lre", 0x202A),
        ("rlo", 0x202E),
        ("word-joiner", 0x2060),
        ("lri", 0x2066),
        ("pdi", 0x2069),
        ("bom", 0xFEFF),
        ("line-sep", 0x2028),
        ("para-sep", 0x2029),
        ("annotation", 0xFFF9),
        ("shorthand", 0x1BCA0),
        ("music", 0x1D173),
        ("tag", 0xE0001),
    ]
    .into_iter()
    .map(|(name, code)| (name, char::from_u32(code).unwrap()))
    .collect()
}

/// Every class of character at the beginning, in the middle and at the
/// end, mixed with quotes, `%`, `\`, `$`, backticks, spaces, CJK,
/// decomposed accents and emoji with a joiner.
fn table_values() -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for (name, mark) in hidden_samples() {
        rows.push((format!("{name}-first"), format!("{mark}mid")));
        rows.push((format!("{name}-mid"), format!("a{mark}b")));
        rows.push((format!("{name}-last"), format!("a{mark}")));
    }
    let zwsp = char::from_u32(0x200B).unwrap();
    let rlo = char::from_u32(0x202E).unwrap();
    let newline = '\n';
    for (name, value) in [
        ("quote", format!("it's{zwsp}here")),
        ("percent", format!("100%{zwsp}off")),
        ("backslash", format!("a\\b{rlo}c")),
        ("dollar", format!("$(touch pwned){zwsp}")),
        ("backtick", format!("`id`{rlo}x")),
        ("spaces", format!("  a b  {newline} ")),
        ("cjk", format!("中文{zwsp}日本語")),
        ("accent", format!("e\u{301}{rlo}cole")),
        ("joiner-emoji", "👩\u{200D}💻".to_owned()),
        ("joiner-emoji-mid", "x👩\u{200D}💻y".to_owned()),
        ("dash-first", format!("-v{zwsp}x")),
        (
            "mixed",
            format!("a'b%c\\d$e`f`g h中文e\u{301}👩\u{200D}💻{rlo}"),
        ),
        ("trailing-newline", "name\n".to_owned()),
        ("trailing-newline-path", "/data/a\nb/wefton.db\n".to_owned()),
    ] {
        rows.push((name.to_owned(), value));
    }
    // Values without hidden characters render exactly as today.
    for plain in [
        "plain",
        "a b",
        "it's",
        "-x",
        "",
        "%s",
        "a$b",
        "$(x)",
        "a`b",
        "中文日本語",
        "e\u{301}",
        "👩💻",
        "❤️",
    ] {
        rows.push((format!("plain:{plain}"), plain.to_owned()));
    }
    rows
}

#[test]
fn every_hidden_class_runs_byte_exact_on_all_shells() {
    for shell in SHELLS {
        let probe = std::process::Command::new(shell)
            .args(["-c", "true"])
            .output()
            .unwrap_or_else(|error| panic!("{shell} missing: {error}"));
        assert!(probe.status.success(), "{shell} cannot run");
    }
    for (name, value) in table_values() {
        let line = PrintedCommand::wefton(&["task", "show"])
            .arg(&value)
            .to_sh();
        assert!(!line.contains('\n'), "{name}: {line:?}");
        if value.ends_with('\n') {
            assert_eq!(line, line_break_notice(&value), "{name}");
            continue;
        }
        assert_eq!(
            line.contains("$(printf"),
            needs_visible_encoding(&value),
            "{name}: {line:?}"
        );
        for shell in SHELLS {
            let argv = run_wefton_argv(shell, &line);
            assert_eq!(
                argv,
                vec![
                    b"task".to_vec(),
                    b"show".to_vec(),
                    value.as_bytes().to_vec(),
                ],
                "{shell} {name}: {line:?}"
            );
        }
    }
}

#[test]
fn quote_round_trips_shell_words() {
    for value in ["a;b", "$(x)", "a b", "it's", "-value", ""] {
        let script = format!(
            "printf '%s' {}",
            wefton_foundation::next_command::quote(value)
        );
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .expect("shell");
        assert!(output.status.success());
        assert_eq!(output.stdout, value.as_bytes());
    }
}

/// Every hostile shape a printed value can take: metacharacters, command
/// substitution, a line break, a leading dash, quotes, spaces, bidi marks,
/// zero-width marks. Invisible marks come from codepoints so none hides in
/// source.
fn hostile_values() -> Vec<String> {
    let mark = |code: u32| char::from_u32(code).unwrap().to_string();
    let lre = mark(0x202A);
    let pdf = mark(0x202C);
    let zwsp = mark(0x200B);
    [
        "; touch pwned",
        "$(touch pwned)",
        "a\ntouch pwned",
        "-p; touch pwned",
        "it's",
        "a b",
        "--actor=x",
        "",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([format!("{lre}evil{pdf}"), format!("a{zwsp}b")])
    .collect()
}

/// One printed command of each shape the tree shows (refusals, notices, help,
/// pipelines), with the hostile value in every value slot, plus the exact
/// argv the fake program must see: the true value, never a changed one.
fn walk_commands(hostile: &str) -> Vec<(PrintedCommand, Vec<String>)> {
    // A leading-dash flag value binds with `=` into one argv word.
    let flag = |name: &str| {
        if hostile.starts_with('-') {
            vec![format!("--{name}={hostile}")]
        } else {
            vec![format!("--{name}"), hostile.to_owned()]
        }
    };
    let mut show = vec!["task".to_owned(), "show".to_owned(), "t_1".to_owned()];
    show.extend(flag("project"));
    show.extend(flag("actor"));
    let mut send = vec!["message".to_owned(), "send".to_owned()];
    send.extend(flag("task"));
    send.extend(flag("project"));
    send.extend(["--".to_owned(), hostile.to_owned(), "<answer>".to_owned()]);
    let mut settings = vec![
        "settings".to_owned(),
        "set".to_owned(),
        "review.mode".to_owned(),
        "standard".to_owned(),
    ];
    settings.extend(flag("project"));
    let mut status = vec!["runner".to_owned(), "status".to_owned()];
    status.extend(flag("project"));
    status.extend(flag("actor"));
    vec![
        (
            PrintedCommand::wefton(&["task", "show"])
                .arg("t_1")
                .flag("project", hostile)
                .flag("actor", hostile),
            show,
        ),
        (
            PrintedCommand::wefton(&["message", "send"])
                .flag("task", hostile)
                .flag("project", hostile)
                .dash()
                .arg(hostile)
                .arg("<answer>"),
            send,
        ),
        (
            PrintedCommand::wefton(&["settings", "set", "review.mode", "standard"])
                .flag("project", hostile),
            settings,
        ),
        (
            PrintedCommand::wefton(&["login"]).arg(hostile),
            vec!["login".to_owned(), hostile.to_owned()],
        ),
        (
            PrintedCommand::wefton(&["runner", "status"])
                .flag("project", hostile)
                .opt_flag("actor", Some(hostile)),
            status,
        ),
        (
            PrintedCommand::new("mkdir", &[]).arg(hostile),
            vec![hostile.to_owned()],
        ),
        (
            PrintedCommand::new("printf", &["%s"]).arg(hostile),
            vec!["%s".to_owned(), hostile.to_owned()],
        ),
    ]
}

/// Run `line` under `shell`: `wefton` and `mkdir` are fakes that write
/// their arguments NUL-separated, while `printf` stays real so the
/// `"$(printf ...)"` quoting form decodes.
fn run_walk_line(shell: &str, line: &str, dir: &std::path::Path) -> std::process::Output {
    let script = format!(
        "wefton() {{ printf '%s\\0' \"$@\"; }}; mkdir() {{ printf '%s\\0' \"$@\"; }}; {line}"
    );
    let output = std::process::Command::new(shell)
        .args(["-c", &script])
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("{shell} missing: {error}"));
    assert!(output.status.success(), "{shell} {line:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{shell} {line:?}: {output:?}");
    output
}

#[test]
fn printed_commands_walk_hostile_values_past_a_fake_wefton() {
    let dir = std::env::temp_dir().join(format!("qr2-walk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("walk dir");
    for hostile in hostile_values() {
        for (command, expected) in walk_commands(&hostile) {
            let line = command.to_sh();
            assert!(!line.contains('\n'), "{line:?}");
            for shell in SHELLS {
                let output = run_walk_line(shell, &line, &dir);
                if line.starts_with("printf ") {
                    // Real printf prints the value, byte for byte.
                    assert_eq!(output.stdout, hostile.as_bytes(), "{shell} {line:?}");
                } else {
                    let mut argv: Vec<Vec<u8>> = output
                        .stdout
                        .split(|byte| *byte == 0)
                        .map(<[u8]>::to_vec)
                        .collect();
                    assert_eq!(argv.pop(), Some(Vec::new()), "{shell} {line:?}");
                    assert_eq!(
                        argv,
                        expected
                            .iter()
                            .map(|word| word.as_bytes().to_vec())
                            .collect::<Vec<_>>(),
                        "{shell} {line:?}"
                    );
                }
                assert!(
                    !dir.join("pwned").exists(),
                    "{shell} {line:?} executed its value"
                );
            }
        }
    }
    // A dash-led positional without the guard would parse as a flag: the dash
    // shape keeps it positional.
    let line = PrintedCommand::wefton(&["task", "show"])
        .dash()
        .arg("-t")
        .to_sh();
    assert_eq!(line, "wefton task show -- -t");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The review's case: `a<newline>b` beside `ab`, each with its own database.
/// The recovery-shaped copy prints a runnable one-line command that copies
/// the exact bytes; the stripped twin is never touched.
#[test]
fn newline_dir_beside_its_stripped_twin_copies_exact_bytes() {
    let dir = std::env::temp_dir().join(format!("qr2-twin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tricky = dir.join("a\nb");
    let twin = dir.join("ab");
    std::fs::create_dir_all(&tricky).expect("walk dir");
    std::fs::create_dir_all(&twin).expect("walk dir");
    std::fs::write(twin.join("wefton.db"), "twin").unwrap();
    std::fs::write(tricky.join("snapshot"), "snap-data").unwrap();
    let db = tricky.join("wefton.db").to_string_lossy().into_owned();
    let copy = tricky.join("snapshot").to_string_lossy().into_owned();
    let line = PrintedCommand::new("cp", &[]).arg(&copy).arg(&db).to_sh();
    assert!(!line.contains('\n'), "{line:?}");
    assert!(line.contains("$(printf"), "{line:?}");
    for shell in SHELLS {
        std::fs::write(tricky.join("wefton.db"), "real").unwrap();
        let output = std::process::Command::new(shell)
            .args(["-c", &line])
            .output()
            .unwrap_or_else(|error| panic!("{shell} missing: {error}"));
        assert!(output.status.success(), "{shell} {line:?}: {output:?}");
        assert_eq!(
            std::fs::read(tricky.join("wefton.db")).unwrap(),
            b"snap-data",
            "{shell}"
        );
        assert_eq!(
            std::fs::read(twin.join("wefton.db")).unwrap(),
            b"twin",
            "{shell}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The review's case: the 👩‍💻 data folder prints a runnable command that
/// reaches exactly that folder on every shell.
#[test]
fn technologist_emoji_data_dir_runs_exact() {
    let value = "👩\u{200D}💻";
    let line = PrintedCommand::wefton(&["runner", "status"])
        .flag("data-dir", value)
        .to_sh();
    assert_eq!(
        line,
        "wefton runner status --data-dir \"$(printf '👩\\342\\200\\215💻')\""
    );
    for shell in SHELLS {
        let argv = run_wefton_argv(shell, &line);
        assert_eq!(
            argv,
            vec![
                b"runner".to_vec(),
                b"status".to_vec(),
                b"--data-dir".to_vec(),
                value.as_bytes().to_vec(),
            ],
            "{shell}: {line:?}"
        );
    }
}

/// Only a value that ends in a line break has no single-line form: the
/// sentence names the folder, and it is not a runnable command.
#[test]
fn trailing_newline_value_names_its_folder() {
    let line = PrintedCommand::new("cp", &[])
        .arg("/data/x/wefton.db\n")
        .arg("/data/x/snapshot")
        .to_sh();
    assert_eq!(line, line_break_notice("/data/x/wefton.db\n"));
    assert!(line.contains("it lies in '/data/x'"), "{line:?}");
    let output = std::process::Command::new("sh")
        .args(["-c", &line])
        .output()
        .expect("shell");
    assert!(!output.status.success(), "{line:?} ran as a command");
}

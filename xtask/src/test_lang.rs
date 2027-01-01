//! A test that starts a program must fix its environment: the product
//! takes its messages' language from the host, and a contributor runs
//! the tests on a host of any language, zone, home or umask. The
//! program's own tests, and any test file that names the program,
//! start programs through the testkit starter only, which pins the
//! language, locale, time zone, home, XDG folders, umask and `WEFTON_*`
//! variables of every child. (The check keeps its first name from when
//! it covered the language alone; the starter it enforces pins the rest.)
//! The scan covers Rust files under tests/ and files ending in tests.rs
//! or _test.rs. Inline #[test] functions in other source files are outside
//! the scan because it cannot separate test starts from production starts.
//! It also runs the rule on long fixed sleeps in tests (`test_sleep`).

use std::{io::Write, path::Path};

/// How a test file of another crate names the product program.
const PRODUCT: [&str; 2] = ["CARGO_BIN_EXE_wefton\"", "installed_wefton("];
const START: &str = "Command::new(";

fn is_test_file(path: &str) -> bool {
    path.ends_with(".rs")
        && (path.contains("/tests/") || path.ends_with("tests.rs") || path.ends_with("_test.rs"))
}

fn in_scope(path: &str, text: &str) -> bool {
    // Every test of the program's own crate may be handed the program.
    path.starts_with("crates/wefton/") || PRODUCT.iter().any(|name| text.contains(name))
}

/// The lines of one test file that start a program by hand. A literal name
/// (`git`, `sh`) is another program and prints nothing of ours.
fn violations(path: &str, text: &str) -> Vec<usize> {
    if !in_scope(path, text) {
        return Vec::new();
    }
    text.match_indices(START)
        .filter(|(at, _)| !is_literal_start(&text[at + START.len()..]))
        .map(|(at, _)| text[..at].matches('\n').count() + 1)
        .collect()
}

/// Whether a program start is a string literal rather than a variable: a
/// plain quote (`"git"`) or an escaped quote (`\"git\"`) inside another
/// string literal, which only names the start instead of running it.
/// The product's own literal name is not excused: `"wefton"` must use
/// the starter like every other start of the program.
fn is_literal_start(after: &str) -> bool {
    let rest = after.trim_start();
    if let Some(quoted) = rest.strip_prefix('"') {
        return quoted
            .split('"')
            .next()
            .is_none_or(|name| name != "wefton" && name != "wefton.exe");
    }
    rest.starts_with("\\\"")
}

/// Marker for the file that implements the pre-main umask pin: the pin
/// runs once before main, not mid-run beside neighbours, so the rule
/// below excuses it.
const UMASK_PIN_MARKER: &str = "check-test-lang: pre-main umask pin";

/// The lines of one test file that change the test process umask: the
/// mask is process-global, so one test would set its neighbours' file
/// modes. Children get theirs from the starter instead.
fn umask_violations(path: &str, text: &str) -> Vec<usize> {
    if !in_scope(path, text) || text.contains(UMASK_PIN_MARKER) {
        return Vec::new();
    }
    text.match_indices("::umask")
        .filter(|(at, _)| {
            text[at + "::umask".len()..]
                .trim_start_matches([' ', '\t'])
                .starts_with('(')
        })
        .map(|(at, _)| text[..at].matches('\n').count() + 1)
        .collect()
}

/// A test keeps its folder in a `TempDir` that lives as long as the test:
/// a forgotten one, or the temp folder itself as a data folder, leaves
/// files behind. No file is excused.
fn temp_violations(text: &str) -> Vec<usize> {
    const FORGET: &str = "mem::forget(";
    let named = |name: &str| {
        ["dir", "tmp", "temp", "root", "home", "folder"]
            .iter()
            .any(|word| name.to_ascii_lowercase().contains(word))
            || text.lines().any(|line| {
                line.contains("tempdir")
                    && (line.contains(&format!("let {name} ="))
                        || line.contains(&format!("let mut {name} =")))
            })
    };
    let forgotten = text.match_indices(FORGET).filter(|(at, _)| {
        let name = text[at + FORGET.len()..].split(')').next().unwrap_or("");
        named(name.trim())
    });
    let shared = [
        "data_dir: std::env::temp_dir()",
        "data_dir = std::env::temp_dir()",
    ]
    .into_iter()
    .flat_map(|use_| text.match_indices(use_).map(move |(at, _)| (at, use_)))
    // A folder of its own below the temp folder is not the temp folder.
    .filter(|(at, use_)| !text[at + use_.len()..].trim_start().starts_with(".join("));
    forgotten
        .chain(shared)
        .map(|(at, _)| text[..at].matches('\n').count() + 1)
        .collect()
}

fn parse_root(args: &[String], out: &mut dyn Write) -> Result<std::path::PathBuf, i32> {
    match args {
        [] => Ok(Path::new(env!("CARGO_MANIFEST_DIR")).join("..")),
        [flag, root] if flag == "--root" => Ok(root.into()),
        _ => {
            let _ = writeln!(out, "FAIL check-test-lang takes only --root DIR");
            Err(2)
        }
    }
}

pub fn run_with_scan(args: &[String], scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let Ok(root) = parse_root(args, out) else {
        return 2;
    };
    let crates = root.join("crates");
    let mut found = Vec::new();
    let mut checked = 0;
    for entry in &scan.entries {
        if entry.kind != crate::scan::Kind::File || !entry.path.starts_with(&crates) {
            continue;
        }
        let name = entry
            .path
            .strip_prefix(&root)
            .unwrap_or(&entry.path)
            .to_string_lossy()
            .replace('\\', "/");
        if !is_test_file(&name) {
            continue;
        }
        checked += 1;
        match std::fs::read_to_string(&entry.path) {
            Ok(text) => {
                found.extend(
                    violations(&name, &text)
                        .into_iter()
                        .map(|line| format!("{name}:{line}: start it with wefton_testkit::command_from or wefton_command_from")),
                );
                found.extend(umask_violations(&name, &text).into_iter().map(|line| {
                    format!("{name}:{line}: never change the test process umask; children get theirs from the starter")
                }));
                found.extend(crate::test_sleep::check([(name.as_str(), text.as_str())]));
                found.extend(temp_violations(&text).into_iter().map(|line| {
                    format!("{name}:{line}: keep the TempDir as long as the test; never forget it or use temp_dir() itself as data")
                }));
            }
            Err(error) => found.push(format!("{name}: unreadable: {error}")),
        }
    }
    found.sort();
    for place in &found {
        let _ = writeln!(out, "FAIL check-test-lang {place}");
    }
    if found.is_empty() {
        let _ = writeln!(
            out,
            "PASS check-test-lang {checked} test files (tests/, *tests.rs, *_test.rs). Review inline tests in other files separately."
        );
        0
    } else {
        1
    }
}

fn run_with(args: &[String], out: &mut dyn Write) -> i32 {
    let Ok(root) = parse_root(args, out) else {
        return 2;
    };
    let scan = crate::scan::collect_roots(&[root.join("crates")]);
    run_with_scan(args, &scan, out)
}

pub fn run(args: &[String]) -> i32 {
    run_with(args, &mut std::io::stdout())
}

#[cfg(test)]
mod tests {
    use super::{temp_violations, umask_violations, violations};

    #[test]
    fn a_hand_made_start_beside_the_product_program_is_found() {
        assert!(super::is_test_file("crates/wefton/tests/it/a.rs"));
        assert!(super::is_test_file("crates/wefton/src/a_tests.rs"));
        assert!(!super::is_test_file("crates/wefton/src/main.rs"));
        let product = "env!(\"CARGO_BIN_EXE_wefton\")";
        let by_hand = format!("let bin = {product};\nCommand::new(bin);\n");
        assert_eq!(violations("crates/cli/tests/it/a.rs", &by_hand), [2]);
        let helper = format!("command_from({product});\nCommand::new(\"git\");\n");
        assert_eq!(
            violations("crates/wefton/tests/it/a.rs", &helper),
            Vec::<usize>::new()
        );
        let handed = "fn run(binary: &Path) { Command::new(binary); }";
        assert_eq!(violations("crates/wefton/tests/it/a.rs", handed), [1]);
        assert_eq!(
            violations("crates/process/tests/it/a.rs", handed),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn a_start_named_inside_a_string_literal_is_not_found() {
        let literal = "\"Command::new(\\\"git\",";
        assert_eq!(
            violations("crates/wefton/tests/it/a.rs", literal),
            Vec::<usize>::new()
        );
        let plain = "Command::new(\"git\");\n";
        assert_eq!(
            violations("crates/wefton/tests/it/a.rs", plain),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn the_product_literal_name_is_not_excused() {
        let wefton = "Command::new(\"wefton\");\n";
        assert_eq!(violations("crates/wefton/tests/it/a.rs", wefton), [1]);
        let exe = "Command::new(\"wefton.exe\");\n";
        assert_eq!(violations("crates/wefton/tests/it/a.rs", exe), [1]);
        let other = "Command::new(\"wefton-helper\");\n";
        assert_eq!(
            violations("crates/wefton/tests/it/a.rs", other),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn a_process_umask_call_is_found_but_a_shell_word_is_not() {
        let call = "unsafe { libc::umask(0o022) };\n";
        assert_eq!(umask_violations("crates/wefton/tests/it/a.rs", call), [1]);
        let shell = "args([\"-c\", \"umask 022; exec \\\"$0\\\"\"]);\n";
        assert_eq!(
            umask_violations("crates/wefton/tests/it/a.rs", shell),
            Vec::<usize>::new()
        );
        assert_eq!(
            umask_violations("crates/process/tests/it/a.rs", call),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn the_pre_main_umask_pin_is_excused() {
        let pin = "// check-test-lang: pre-main umask pin\nunsafe { libc::umask(0o022) };\n";
        assert_eq!(
            umask_violations("crates/wefton/tests/it/a.rs", pin),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn a_forgotten_temp_folder_and_the_temp_folder_as_data_are_found() {
        let text = "std::mem::forget(dir);\nlet keep = tempfile::tempdir();\nstd::mem::forget(keep);\n\
                    data_dir: std::env::temp_dir(),\ndata_dir: std::env::temp_dir().join(\"own\"),\n\
                    std::mem::forget(graph);\n";
        assert_eq!(temp_violations(text), [1, 3, 4]);
    }

    #[test]
    fn run_with_root_scans_the_given_directory() {
        let dir = std::env::temp_dir().join(format!("xtask-test-lang-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("crates/wefton/tests/it/bad.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let src = "fn f(b: &Path) { Command::new(b); libc::umask(0o022); }\n";
        std::fs::write(&file, src).unwrap();
        let mut out = Vec::new();
        let args = ["--root".into(), dir.to_string_lossy().into_owned()];
        let rc = super::run_with(&args, &mut out);
        let mixed = dir.join("crates/wefton/src/mixed.rs");
        std::fs::create_dir_all(mixed.parent().unwrap()).unwrap();
        std::fs::rename(&file, &mixed).unwrap();
        let mut pass = Vec::new();
        let pass_rc = super::run_with(&args, &mut pass);
        let _ = std::fs::remove_dir_all(&dir);
        let pass = String::from_utf8(pass).unwrap();
        assert_eq!(pass_rc, 0, "{pass}");
        assert!(pass.contains("Review inline tests"), "{pass}");
        let text = String::from_utf8(out).unwrap();
        assert_eq!(rc, 1, "{text}");
        assert!(text.contains("bad.rs:1: start it with"), "{text}");
        assert!(text.contains("bad.rs:1: never change"), "{text}");
    }
}

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 10_000;
const MAX_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;
const SCRIPT_STEMS: [&str; 4] = ["node", "python", "python3", "py"];
const SPAWN_NEEDLES: [&str; 2] = ["Command::new(\"", "find_on_path(\""];
/// (path relative to workspace root, exact line fragment) pairs that are not
/// wefton operations: resolving a user-installed npm shim to the user's own
/// node runtime. Any other production spawn of node/python fails this check.
const ALLOWLIST: [(&str, &str); 1] = [(
    "crates/process/src/runtime_launch.rs",
    "find_on_path(\"node\"",
)];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

pub fn run(args: &[String]) -> i32 {
    run_with(args, &mut std::io::stdout())
}

fn run_with(args: &[String], out: &mut dyn Write) -> i32 {
    let root = match parse_root(args, out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let scan = crate::scan::collect_roots(&[root.join("crates")]);
    check_root_with_scan(&root, &scan, out)
}

pub fn run_with_scan(args: &[String], scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let root = match parse_root(args, out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    check_root_with_scan(&root, scan, out)
}

fn parse_root(args: &[String], out: &mut dyn Write) -> Result<PathBuf, i32> {
    let mut root = workspace();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                let Some(value) = args.get(i + 1).filter(|v| !v.starts_with("--")) else {
                    let _ = writeln!(out, "FAIL check-no-script-runtime --root needs a value");
                    return Err(2);
                };
                root = value.into();
                i += 2;
            }
            _ => {
                let _ = writeln!(
                    out,
                    "FAIL check-no-script-runtime unknown argument {}",
                    args[i]
                );
                return Err(2);
            }
        }
    }
    Ok(root)
}

/// A production file is a `.rs` file under `crates/` with a `src` directory
/// on its ancestor chain, mirroring the old recursive walk.
fn under_src_dir(crates: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(crates) else {
        return false;
    };
    let mut components = relative.components();
    if components.next_back().is_none() {
        return false;
    }
    components.any(|component| component.as_os_str() == "src")
}

fn check_root_with_scan(root: &Path, scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let crates = root.join("crates");
    let mut files: Vec<&Path> = scan
        .entries
        .iter()
        .filter(|entry| entry.kind == crate::scan::Kind::File)
        .map(|entry| entry.path.as_path())
        .filter(|path| {
            under_src_dir(&crates, path)
                && path.extension().is_some_and(|extension| extension == "rs")
        })
        .collect();
    files.sort();
    files.truncate(MAX_FILES);
    let mut violations: Vec<String> = Vec::new();
    for path in &files {
        let Ok(text) = read_bounded(path, MAX_BYTES_PER_FILE) else {
            continue;
        };
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_no, line) in violations_in(&rel, &text) {
            violations.push(format!("{rel}:{line_no}: {line}"));
        }
    }
    if violations.is_empty() {
        let _ = writeln!(
            out,
            "PASS check-no-script-runtime {} production files scanned",
            files.len()
        );
        0
    } else {
        for violation in &violations {
            let _ = writeln!(out, "FAIL check-no-script-runtime {violation}");
        }
        let _ = writeln!(
            out,
            "FAIL check-no-script-runtime {} production node/python spawn(s) found",
            violations.len()
        );
        1
    }
}

fn read_bounded(path: &Path, cap: u64) -> io::Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(cap + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(io::Error::other("file exceeds scan cap"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Returns (1-based line number, trimmed line) for each spawn-shaped
/// node/python literal outside `#[cfg(test)]` regions and the allowlist.
fn violations_in(rel: &str, text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut test_brace_balance: Option<i64> = None;
    let mut pending_test = false;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]") {
            pending_test = true;
        }
        if pending_test {
            let delta = line.matches('{').count() as i64 - line.matches('}').count() as i64;
            match test_brace_balance {
                None => {
                    if delta > 0 {
                        test_brace_balance = Some(delta);
                        pending_test = false;
                    }
                }
                Some(balance) => {
                    let next = balance + delta;
                    if next <= 0 {
                        test_brace_balance = None;
                        pending_test = false;
                    } else {
                        test_brace_balance = Some(next);
                    }
                }
            }
            if test_brace_balance.is_some() || pending_test {
                continue;
            }
        } else if test_brace_balance.is_some() {
            continue;
        }
        if ALLOWLIST
            .iter()
            .any(|(path, fragment)| *path == rel && line.contains(fragment))
        {
            continue;
        }
        if spawns_script_runtime(line) {
            found.push((index + 1, trimmed.to_owned()));
        }
    }
    found
}

fn spawns_script_runtime(line: &str) -> bool {
    for needle in SPAWN_NEEDLES {
        let mut rest = line;
        while let Some(at) = rest.find(needle) {
            let after = &rest[at + needle.len()..];
            let Some(end) = after.find('"') else {
                return false;
            };
            if is_script_stem(&after[..end]) {
                return true;
            }
            rest = &after[end..];
        }
    }
    false
}

fn is_script_stem(program: &str) -> bool {
    let base = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    let stem = base.strip_suffix(".exe").unwrap_or(&base);
    SCRIPT_STEMS.contains(&stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_dirs_under_src_are_scanned_through_entries() {
        let dir = wefton_testkit::TempDir::new("wefton-no-script-target");
        let evil = dir.join("crates").join("x").join("src").join("target");
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::write(evil.join("evil.rs"), "let a = Command::new(\"node\");\n").unwrap();
        let root = dir.to_string_lossy().into_owned();
        assert_eq!(run(&["--root".to_string(), root.clone()]), 1);
        let scan = crate::scan::collect_roots(&[dir.to_path_buf()]);
        let mut out = Vec::new();
        assert_eq!(
            run_with_scan(&["--root".to_string(), root], &scan, &mut out),
            1
        );
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("FAIL check-no-script-runtime")
        );
    }

    #[test]
    fn flags_command_new_node_and_python() {
        let text = "let a = Command::new(\"node\");\nlet b = Command::new(\"python3\");";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, 1);
        assert_eq!(found[1].0, 2);
    }

    #[test]
    fn flags_path_and_exe_forms() {
        let text =
            "Command::new(\"C:\\\\tools\\\\node.exe\");\nfind_on_path(\"python\", env, \"win32\")";
        assert_eq!(violations_in("crates/x/src/lib.rs", text).len(), 2);
    }

    #[test]
    fn allows_user_argv_validation_and_labels() {
        let text = "\"node\" => { /* validate flags */ }\nlet label = \"python\";\nlet argv = vec![\"node\"];\nCommand::new(&program)";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn allowlist_covers_only_the_user_shim_site() {
        let text = "find_on_path(\"node\", env, \"win32\")";
        assert!(violations_in("crates/process/src/runtime_launch.rs", text).is_empty());
        assert_eq!(violations_in("crates/x/src/lib.rs", text).len(), 1);
    }

    #[test]
    fn workspace_tip_has_no_unallowlisted_spawn() {
        let mut sink: Vec<u8> = Vec::new();
        let root = workspace();
        let scan = crate::scan::collect_roots(&[root.join("crates")]);
        assert_eq!(
            check_root_with_scan(&root, &scan, &mut sink),
            0,
            "{}",
            String::from_utf8_lossy(&sink)
        );
    }

    #[test]
    fn skips_cfg_test_modules() {
        let text = "#[cfg(test)]\nmod tests {\n    let _ = Command::new(\"node\");\n}\nlet _ = Command::new(\"sh\");";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }
}

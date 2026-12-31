use std::{
    collections::HashSet,
    fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy)]
enum MatchKind {
    Extension,
    Name,
    Prefix,
}
const TYPES: &[(&str, MatchKind, bool)] = &[
    (".rs", MatchKind::Extension, true),
    (".toml", MatchKind::Extension, true),
    (".json", MatchKind::Extension, true),
    (".jsonl", MatchKind::Extension, true),
    (".yaml", MatchKind::Extension, true),
    (".yml", MatchKind::Extension, true),
    (".sh", MatchKind::Extension, true),
    (".bash", MatchKind::Extension, true),
    (".ps1", MatchKind::Extension, true),
    (".psm1", MatchKind::Extension, true),
    (".py", MatchKind::Extension, true),
    (".js", MatchKind::Extension, true),
    (".mjs", MatchKind::Extension, true),
    (".cjs", MatchKind::Extension, true),
    (".ts", MatchKind::Extension, true),
    (".css", MatchKind::Extension, true),
    (".html", MatchKind::Extension, true),
    (".c", MatchKind::Extension, true),
    (".h", MatchKind::Extension, true),
    (".cmd", MatchKind::Extension, true),
    (".bat", MatchKind::Extension, true),
    (".service", MatchKind::Extension, true),
    (".timer", MatchKind::Extension, true),
    ("containerfile", MatchKind::Name, true),
    ("dockerfile", MatchKind::Name, true),
    ("makefile", MatchKind::Name, true),
    (".md", MatchKind::Extension, false),
    (".txt", MatchKind::Extension, false),
    (".lock", MatchKind::Extension, false),
    (".png", MatchKind::Extension, false),
    (".svg", MatchKind::Extension, false),
    (".ico", MatchKind::Extension, false),
    (".jpg", MatchKind::Extension, false),
    (".gif", MatchKind::Extension, false),
    (".webp", MatchKind::Extension, false),
    (".woff2", MatchKind::Extension, false),
    (".pdf", MatchKind::Extension, false),
    (".gitignore", MatchKind::Name, false),
    (".gitattributes", MatchKind::Name, false),
    (".editorconfig", MatchKind::Name, false),
    (".gitkeep", MatchKind::Name, false),
    (".npmrc", MatchKind::Name, false),
    ("license", MatchKind::Prefix, false),
    ("notice", MatchKind::Prefix, false),
];
fn classify(path: &Path) -> Option<bool> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    TYPES.iter().find_map(|(pattern, kind, counted)| {
        let matched = match kind {
            MatchKind::Extension => name.ends_with(pattern) && name.len() > pattern.len(),
            MatchKind::Name => name == *pattern,
            MatchKind::Prefix => name.starts_with(pattern),
        };
        matched.then_some(*counted)
    })
}
fn lines(path: &Path) -> io::Result<u64> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut total = 0u64;
    let mut last = None;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        total += buf.iter().filter(|&&b| b == b'\n').count() as u64;
        last = buf.last().copied();
        let len = buf.len();
        reader.consume(len);
    }
    Ok(total + u64::from(last.is_some() && last != Some(b'\n')))
}
fn display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

pub fn run(args: &[String]) -> i32 {
    let mut root = workspace();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => root = value.into(),
                _ => {
                    eprintln!("Usage: check-size [--root DIR]");
                    return 2;
                }
            }
        } else {
            eprintln!("Usage: check-size [--root DIR]");
            return 2;
        }
    }
    check(&root, &mut io::stdout())
}
fn check(root: &Path, out: &mut dyn io::Write) -> i32 {
    let mut problems = 0;
    let mut count = 0;
    let mut warns = 0;
    let mut command = Command::new("git");
    #[cfg(test)]
    command.env("GIT_CEILING_DIRECTORIES", std::env::temp_dir());
    let result = command
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output();
    let bytes = match result {
        Ok(output) if output.status.success() => output.stdout,
        Ok(output) => {
            let _ = writeln!(
                out,
                "FAIL check-size git: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            let _ = writeln!(out, "check-size: FAIL 1 problems");
            return 1;
        }
        Err(err) => {
            let _ = writeln!(out, "FAIL check-size git: {err}");
            let _ = writeln!(out, "check-size: FAIL 1 problems");
            return 1;
        }
    };
    #[cfg(unix)]
    fn path_from_bytes(b: &[u8]) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(b))
    }
    #[cfg(not(unix))]
    fn path_from_bytes(b: &[u8]) -> PathBuf {
        PathBuf::from(String::from_utf8_lossy(b).into_owned())
    }
    let paths: HashSet<PathBuf> = bytes
        .split(|&b| b == 0)
        .filter(|b| !b.is_empty())
        .map(path_from_bytes)
        .collect();
    if paths.is_empty() {
        let _ = writeln!(out, "FAIL check-size empty enumeration");
        problems += 1;
    }
    let canonical_root = fs::canonicalize(root).ok();
    // The enumerated set only feeds the symlink-target check below, so when
    // the tree holds no symlink the per-file canonicalization pass is pure
    // overhead: one cheap lstat sweep replaces thousands of syscalls.
    let has_symlink = paths
        .iter()
        .any(|p| fs::symlink_metadata(root.join(p)).is_ok_and(|m| m.file_type().is_symlink()));
    let enumerated: HashSet<PathBuf> = if has_symlink {
        paths
            .iter()
            .filter_map(|p| {
                fs::symlink_metadata(root.join(p))
                    .ok()
                    .filter(|m| !m.file_type().is_symlink())
                    .and_then(|_| fs::canonicalize(root.join(p)).ok())
            })
            .collect()
    } else {
        HashSet::new()
    };
    let mut paths: Vec<_> = paths.into_iter().collect();
    paths.sort();
    for path in paths {
        let name = display(&path);
        let full = root.join(&path);
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let _ = writeln!(out, "INFO check-size {name} missing; skipped");
                continue;
            }
            Err(e) => {
                let _ = writeln!(out, "FAIL check-size {name}: {e}");
                problems += 1;
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            match fs::canonicalize(&full) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let _ = writeln!(out, "FAIL check-size symlink {name} is dangling");
                    problems += 1;
                }
                Err(e) => {
                    let _ = writeln!(out, "FAIL check-size symlink {name}: {e}");
                    problems += 1;
                }
                Ok(target)
                    if !canonical_root
                        .as_ref()
                        .is_some_and(|r| target.starts_with(r)) =>
                {
                    let _ = writeln!(
                        out,
                        "FAIL check-size symlink {name} points outside the root"
                    );
                    problems += 1;
                }
                Ok(target) if !enumerated.contains(&target) => {
                    let _ = writeln!(
                        out,
                        "FAIL check-size symlink {name} target is not enumerated"
                    );
                    problems += 1;
                }
                Ok(_) => {
                    let _ = writeln!(out, "INFO check-size symlink {name} skipped");
                }
            }
            continue;
        }
        if meta.is_dir() {
            let _ = writeln!(out, "FAIL check-size submodule {name}");
            problems += 1;
            continue;
        }
        // The vendored engine tree below vendor/ is pinned by hash with our
        // changes as patch files (see vendor/README.md and the vendor
        // test): its lines and extensions are upstream's, not ours, and
        // the pinning data beside it is machine-checked, so neither is
        // counted nor classified here.
        if path.starts_with(Path::new("vendor")) {
            continue;
        }
        match classify(&path) {
            None => {
                let _ = writeln!(out, "FAIL check-size unclassified {name}");
                problems += 1;
            }
            Some(false) => (),
            Some(true) => match lines(&full) {
                Ok(n) => {
                    count += 1;
                    if n > 800 {
                        let _ = writeln!(out, "WARN check-size {name} {n} lines (target 800)");
                        warns += 1;
                    }
                }
                Err(e) => {
                    let _ = writeln!(out, "FAIL check-size {name}: {e}");
                    problems += 1;
                }
            },
        }
    }
    if count == 0 {
        let _ = writeln!(out, "FAIL check-size no counted files");
        problems += 1;
    }
    if problems == 0 {
        let _ = writeln!(out, "check-size: PASS {count} files, {warns} over 800");
        0
    } else {
        let _ = writeln!(out, "check-size: FAIL {problems} problems");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new(name: &str, init: bool) -> Self {
            let p = std::env::temp_dir().join(format!("xtask-size-{name}-{}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            let f = Self(p);
            if init {
                f.git(&["init", "-q"]);
            }
            f
        }
        fn git(&self, args: &[&str]) {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&self.0)
                    .args(args)
                    .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fn put(&self, name: &str, bytes: &[u8]) {
            let p = self.0.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, bytes).unwrap();
        }
        fn track(&self, name: &str) {
            self.git(&["add", "--", name]);
        }
        fn run(&self) -> (i32, String) {
            let mut out = Vec::new();
            let code = check(&self.0, &mut out);
            (code, String::from_utf8(out).unwrap())
        }
        fn control(&self) {
            self.put("control.rs", b"ok\n");
            self.track("control.rs");
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn sample(name: &str, n: usize, end: &[u8]) -> (i32, String) {
        let f = Fixture::new(name, true);
        f.put("x.rs", &end.repeat(n));
        f.track("x.rs");
        f.run()
    }
    #[test]
    fn size_1500_lines_warns_and_passes() {
        let (c, o) = sample("size_1500_lines_warns_and_passes", 1500, b"x\n");
        assert_eq!(c, 0, "{o}");
        assert!(
            o.contains("WARN check-size x.rs 1500 lines (target 800)"),
            "{o}"
        );
        assert!(o.contains("check-size: PASS 1 files, 1 over 800"), "{o}");
    }
    #[test]
    fn size_1501_lines_warns_and_passes() {
        let (code, out) = sample("size_1501_lines_warns_and_passes", 1501, b"x\n");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-size x.rs 1501 lines (target 800)"),
            "{out}"
        );
        assert!(
            out.contains("check-size: PASS 1 files, 1 over 800"),
            "{out}"
        );
    }
    #[test]
    fn size_801_lines_warns_and_passes() {
        let (c, o) = sample("size_801_lines_warns_and_passes", 801, b"x\n");
        assert_eq!(c, 0);
        assert!(o.contains("WARN check-size x.rs 801 lines"));
    }
    #[test]
    fn size_900_lines_warns_and_passes() {
        let (c, o) = sample("size_900_lines_warns_and_passes", 900, b"x\n");
        assert_eq!(c, 0, "{o}");
        assert!(
            o.contains("WARN check-size x.rs 900 lines (target 800)"),
            "{o}"
        );
        assert!(o.contains("check-size: PASS 1 files, 1 over 800"), "{o}");
        assert!(!o.contains("FAIL check-size x.rs"), "{o}");
    }
    #[test]
    fn size_1600_lines_warns_and_passes() {
        let (c, o) = sample("size_1600_lines_warns_and_passes", 1600, b"x\n");
        assert_eq!(c, 0, "{o}");
        assert!(
            o.contains("WARN check-size x.rs 1600 lines (target 800)"),
            "{o}"
        );
        assert!(o.contains("check-size: PASS 1 files, 1 over 800"), "{o}");
        assert!(!o.contains("FAIL check-size x.rs"), "{o}");
    }
    #[test]
    fn size_untracked_new_file_is_counted() {
        let f = Fixture::new("size_untracked_new_file_is_counted", true);
        f.put("x.rs", &b"x\n".repeat(1501));
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-size x.rs 1501 lines (target 800)"),
            "{out}"
        );
    }
    #[test]
    fn size_gitignored_file_is_skipped() {
        let f = Fixture::new("size_gitignored_file_is_skipped", true);
        f.control();
        f.put(".gitignore", b"ignored.rs\n");
        f.put("ignored.rs", &b"x\n".repeat(1501));
        assert_eq!(f.run().0, 0);
    }
    #[test]
    fn size_empty_enumeration_fails() {
        let f = Fixture::new("size_empty_enumeration_fails", true);
        assert!(f.run().1.contains("FAIL check-size empty enumeration"));
    }
    #[test]
    fn size_no_counted_files_fails() {
        let f = Fixture::new("size_no_counted_files_fails", true);
        f.put("README.md", b"x");
        assert!(f.run().1.contains("FAIL check-size no counted files"));
    }
    #[test]
    fn size_deleted_cached_file_is_skipped() {
        let f = Fixture::new("size_deleted_cached_file_is_skipped", true);
        f.control();
        f.put("gone.rs", b"x");
        f.track("gone.rs");
        fs::remove_file(f.0.join("gone.rs")).unwrap();
        let (c, o) = f.run();
        assert_eq!(c, 0);
        assert!(o.contains("INFO check-size gone.rs"));
    }
    #[test]
    fn size_unclassified_extension_fails() {
        let f = Fixture::new("size_unclassified_extension_fails", true);
        f.control();
        f.put("x.foo", b"x");
        assert!(f.run().1.contains("FAIL check-size unclassified x.foo"));
    }
    #[test]
    fn size_vendor_tree_is_exempt() {
        let f = Fixture::new("size_vendor_tree_is_exempt", true);
        f.control();
        // Third-party engine sources: unclassified extensions and long
        // files below vendor/obscura/ are pinned by hash and patch, not by
        // this check.
        f.put("vendor/obscura/font.otf", b"x");
        f.put("vendor/obscura/big.rs", &b"x\n".repeat(1501));
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("check-size: PASS 1 files, 0 over 800"),
            "{out}"
        );
        assert!(!out.contains("unclassified"), "{out}");
        assert!(!out.contains("big.rs"), "{out}");
    }
    #[test]
    fn size_counts_systemd_service_and_timer_units() {
        let f = Fixture::new("size_counts_systemd_service_and_timer_units", true);
        for name in ["runner@.service", "watchdog@.timer"] {
            f.put(name, &b"x\n".repeat(1500));
        }
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        for name in ["runner@.service", "watchdog@.timer"] {
            f.put(name, &b"x\n".repeat(1501));
        }
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        for name in ["runner@.service", "watchdog@.timer"] {
            assert!(
                out.contains(&format!("WARN check-size {name} 1501 lines (target 800)")),
                "{out}"
            );
        }
    }
    #[test]
    fn size_extension_table_is_case_insensitive() {
        let f = Fixture::new("size_extension_table_is_case_insensitive", true);
        f.put("A.RS", &b"x\n".repeat(1501));
        f.put("NOTES.MD", b"x");
        let (_, o) = f.run();
        assert!(o.contains("WARN check-size A.RS 1501"), "{o}");
        assert!(!o.contains("unclassified NOTES.MD"));
    }
    #[test]
    fn size_every_listed_extension_classified() {
        let f = Fixture::new("size_every_listed_extension_classified", true);
        for (s, kind, count) in TYPES {
            let name = match kind {
                MatchKind::Extension => format!("x{s}"),
                MatchKind::Name | MatchKind::Prefix => s.to_string(),
            };
            f.put(&name, b"x\n");
            assert_eq!(classify(Path::new(&name)), Some(*count), "{name}");
        }
        assert_eq!(f.run().0, 0);
    }
    #[test]
    fn size_jsonl_counted() {
        let f = Fixture::new("size_jsonl_counted", true);
        f.put("data.jsonl", &b"x\n".repeat(1501));
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-size data.jsonl 1501 lines (target 800)"),
            "{out}"
        );

        f.put("data.jsonl", &b"x\n".repeat(3));
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("check-size: PASS 1 files, 0 over 800"));
    }
    #[test]
    fn size_table_exact_name_entry() {
        let f = Fixture::new("size_table_exact_name_entry", true);
        f.control();
        f.put(".npmrc", b"example\n");
        let (code, out) = f.run();
        assert_eq!(classify(Path::new(".npmrc")), Some(false));
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("check-size: PASS 1 files, 0 over 800"));
    }
    #[test]
    fn size_crlf_counts_one_per_line() {
        let (code, out) = sample("size_crlf_counts_one_per_line_1501", 1501, b"x\r\n");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-size x.rs 1501 lines (target 800)"),
            "{out}"
        );
        assert_eq!(
            sample("size_crlf_counts_one_per_line_1500", 1500, b"x\r\n").0,
            0
        );
    }
    #[test]
    fn size_no_trailing_newline_counted() {
        let f = Fixture::new("size_no_trailing_newline_counted", true);
        let mut b = b"x\n".repeat(1500);
        b.push(b'x');
        f.put("x.rs", &b);
        let (code, out) = f.run();
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-size x.rs 1501 lines (target 800)"),
            "{out}"
        );
    }
    #[test]
    fn size_non_utf8_content_counted() {
        let (code, out) = sample("size_non_utf8_content_counted", 1501, b"\xff\n");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-size x.rs 1501 lines (target 800)"),
            "{out}"
        );
    }
    #[test]
    fn size_path_with_space_and_cjk() {
        let f = Fixture::new("size_path_with_space_and_cjk", true);
        f.put("a b/專案.rs", &b"x\n".repeat(1501));
        assert!(f.run().1.contains("WARN check-size a b/專案.rs 1501"));
    }
    #[test]
    fn size_not_a_git_repo_fails() {
        let f = Fixture::new("size_not_a_git_repo_fails", false);
        let (code, out) = f.run();
        assert_eq!(code, 1);
        assert!(out.contains("FAIL check-size git:"));
    }
    #[cfg(unix)]
    fn symlink_case(name: &str, target: &str, expected: &str) {
        use std::os::unix::fs::symlink;
        let f = Fixture::new(name, true);
        f.control();
        symlink(target, f.0.join("link.rs")).unwrap();
        let (_, o) = f.run();
        assert!(o.contains(expected), "{o}");
    }
    #[cfg(unix)]
    #[test]
    fn size_symlink_outside_root_fails() {
        symlink_case(
            "size_symlink_outside_root_fails",
            "/tmp",
            "points outside the root",
        );
    }
    #[cfg(unix)]
    #[test]
    fn size_symlink_dangling_fails() {
        symlink_case("size_symlink_dangling_fails", "missing", "is dangling");
    }
    #[cfg(unix)]
    #[test]
    fn size_symlink_inside_root_skipped() {
        symlink_case(
            "size_symlink_inside_root_skipped",
            "control.rs",
            "INFO check-size symlink link.rs skipped",
        );
    }
    #[cfg(windows)]
    #[test]
    fn size_symlink_outside_root_fails() {
        println!("SKIP");
    }
    #[cfg(windows)]
    #[test]
    fn size_symlink_dangling_fails() {
        println!("SKIP");
    }
    #[cfg(windows)]
    #[test]
    fn size_symlink_inside_root_skipped() {
        println!("SKIP");
    }
    #[test]
    fn size_rejects_unknown_flag() {
        assert_eq!(run(&["--bad".into()]), 2);
    }
}

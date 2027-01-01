use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

#[derive(Clone, Copy)]
struct Options {
    frozen: bool,
    require_all: bool,
    skip_tests: bool,
}
pub fn run(args: &[String]) -> i32 {
    let mut frozen = false;
    let mut require_all = false;
    let mut list = false;
    let mut skip_tests = false;
    for arg in args {
        match arg.as_str() {
            "--frozen" => frozen = true,
            "--require-all" => require_all = true,
            "--list" => list = true,
            // Only the public-CI rehearsal uses this: neither a developer
            // session nor a user namespace can stand for GitHub's disposable
            // runner, so the `cargo test` runs are left to the merge gate
            // and to ci.yml on GitHub. ci.yml keeps the full command.
            "--skip-tests" => skip_tests = true,
            _ => {
                eprintln!("Usage: check [--frozen] [--require-all] [--list] [--skip-tests]");
                return 2;
            }
        }
    }
    if list {
        for (name, _) in steps(frozen, require_all) {
            if skip_tests && is_test_step(&name) {
                continue;
            }
            println!("{name}");
        }
        return 0;
    }
    let mut cargo = |program: &str, args: &[String], dir: &Path| {
        Command::new(program)
            .args(args)
            .current_dir(dir)
            .status()
            .map_or(1, |s| s.code().unwrap_or(1))
    };
    let mut metadata = |dir: &Path| {
        let output = Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(dir)
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("cargo metadata failed".into());
        }
        String::from_utf8(output.stdout).map_err(|e| e.to_string())
    };
    // One workspace walk shared by the tree-scanning internal checks below.
    // Each check filters the same entry list with its own predicate.
    let scan = crate::scan::collect_roots(&[root()]);
    let mut internal = |name: &str, args: &[String]| match name {
        "check-engine-lock" => run_engine_lock(args),
        "check-size" => crate::size::run(args),
        "check-layers" => crate::arch::run_layers(args),
        "check-acceptance" => crate::accept::run_with_scan(args, &scan),
        "check-release-features" => crate::release_features::run(args),
        "check-release-public" => crate::release_public::run(args),
        "check-test-lang" => crate::test_lang::run_with_scan(args, &scan, &mut io::stdout()),
        "check-no-script-runtime" => {
            crate::no_script_runtime::run_with_scan(args, &scan, &mut io::stdout())
        }
        "check-sandbox-limits" => {
            crate::sandbox_limits::run_with_scan(args, &scan, &mut io::stdout())
        }
        "check-gateway-guards" => crate::gateway_guards::run(args),
        "check-printed-commands" => {
            crate::printed_commands::run_with_scan(args, &scan, &mut io::stdout())
        }
        "check-todo" => crate::todo::run(args),
        _ => crate::arch::run_src_with_scan(args, &scan),
    };
    execute(
        Options {
            frozen,
            require_all,
            skip_tests,
        },
        &root(),
        &mut cargo,
        &mut metadata,
        &mut internal,
        &mut io::stdout(),
    )
}
/// True when cargo stopped because a crate is not in the local cache, not
/// because the lock file disagrees with the manifest.
fn engine_crates_missing(stderr: &str) -> bool {
    !stderr.contains("lock file")
        && (stderr.contains("failed to download")
            || stderr.contains("attempting to make an HTTP request, but --offline"))
}

pub fn run_engine_lock(args: &[String]) -> i32 {
    let dir = match args {
        [] => root(),
        [flag, dir] if flag == "--root" => PathBuf::from(dir),
        _ => {
            eprintln!("Usage: check-engine-lock [--root DIR]");
            return 2;
        }
    };
    match dir.join("engine/Cargo.toml").try_exists() {
        Ok(false) => {
            println!("check-engine-lock: no engine/Cargo.toml; nothing to check");
            return 0;
        }
        Ok(true) => {}
        Err(error) => {
            eprintln!("check-engine-lock: {error}");
            return 1;
        }
    }
    let output = match Command::new("cargo")
        .args(["metadata", "--locked", "--offline", "--format-version", "1"])
        .current_dir(dir.join("engine"))
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            eprintln!("check-engine-lock: {error}");
            return 1;
        }
    };
    if output.status.success() {
        println!("check-engine-lock: PASS");
        return 0;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if engine_crates_missing(&stderr) {
        // An offline machine that never fetched the crates of engine/ cannot
        // answer the question. Say so instead of blaming the lock file; the
        // release workflow asks again with the crates at hand.
        println!(
            "check-engine-lock: NOT CHECKED: the crates of engine/ are not on this machine and this run is offline"
        );
        return 0;
    }
    let detail = stderr
        .lines()
        .find(|line| line.starts_with("error:"))
        .unwrap_or("cargo metadata failed");
    if stderr.contains("lock file")
        && (stderr.contains("needs to be updated")
            || stderr.contains("cannot update the lock file"))
    {
        eprintln!(
            "check-engine-lock: engine lock does not match manifest; run cargo generate-lockfile --offline in engine/"
        );
    } else {
        eprintln!("check-engine-lock: {detail}");
    }
    1
}
enum Step {
    Fmt,
    Cargo(Vec<String>),
    Internal(Vec<String>),
}

/// The `cargo test` runs. `--skip-tests` leaves exactly these out; clippy,
/// fmt and every internal check still run. The names are also listed in
/// tools/release/public_ci.py (SKIPPED_TEST_STEPS), which names them in the
/// export output.
fn is_test_step(name: &str) -> bool {
    matches!(
        name,
        "test" | "test-wefton-test-runtime" | "test-wefton-pdf"
    )
}

fn steps(frozen: bool, require_all: bool) -> Vec<(String, Step)> {
    let mut clippy = vec!["clippy", "--workspace", "--all-targets"];
    let mut test = vec!["test", "--workspace", "--no-fail-fast"];
    let mut test_wefton_rt = vec![
        "test",
        "-p",
        "wefton",
        "--features",
        "test-runtime",
        "--no-fail-fast",
    ];
    // The shipped combination (`-p wefton --features pdf`, as the release
    // build uses it): built by check-release-features, tested here, so the
    // pdf-gated tests and behavior run in CI and not only at release time.
    let mut test_wefton_pdf = vec![
        "test",
        "-p",
        "wefton",
        "--features",
        "pdf",
        "--no-fail-fast",
    ];
    if frozen {
        clippy.push("--frozen");
        test.push("--frozen");
        test_wefton_rt.push("--frozen");
        test_wefton_pdf.push("--frozen");
    }
    clippy.extend(["--", "-D", "warnings"]);
    test.extend(["--", "--test-threads=2"]);
    test_wefton_rt.extend(["--", "--test-threads=2"]);
    test_wefton_pdf.extend(["--", "--test-threads=2"]);
    let args = |values: Vec<&str>| values.into_iter().map(String::from).collect();
    let layers = if require_all {
        vec!["--require-all".to_string()]
    } else {
        vec![]
    };
    vec![
        ("fmt".into(), Step::Fmt),
        ("clippy".into(), Step::Cargo(args(clippy))),
        ("test".into(), Step::Cargo(args(test))),
        (
            "test-wefton-test-runtime".into(),
            Step::Cargo(args(test_wefton_rt)),
        ),
        ("test-wefton-pdf".into(), Step::Cargo(args(test_wefton_pdf))),
        ("check-size".into(), Step::Internal(vec![])),
        ("check-layers".into(), Step::Internal(layers)),
        ("check-src".into(), Step::Internal(vec![])),
        ("check-acceptance".into(), Step::Internal(vec![])),
        ("check-release-features".into(), Step::Internal(vec![])),
        // Keep the same pre-release policy as the receipt gate.
        (
            "check-release-public".into(),
            Step::Internal(crate::release_public::pre_release_args()),
        ),
        ("check-no-script-runtime".into(), Step::Internal(vec![])),
        ("check-sandbox-limits".into(), Step::Internal(vec![])),
        ("check-test-lang".into(), Step::Internal(vec![])),
        ("check-gateway-guards".into(), Step::Internal(vec![])),
        ("check-engine-lock".into(), Step::Internal(vec![])),
        ("check-printed-commands".into(), Step::Internal(vec![])),
        ("check-todo".into(), Step::Internal(vec![])),
    ]
}

fn write_layers_metadata(json: &str) -> Option<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "xtask-check-layers-{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::write(&path, json).ok()?;
    Some(path)
}

fn execute(
    options: Options,
    root: &Path,
    cargo: &mut dyn FnMut(&str, &[String], &Path) -> i32,
    metadata: &mut dyn FnMut(&Path) -> Result<String, String>,
    internal: &mut dyn FnMut(&str, &[String]) -> i32,
    out: &mut dyn Write,
) -> i32 {
    // One `cargo metadata` for the fmt plan and `check-layers` instead of one
    // spawn each. The file is skipped when the fetch failed (each step then
    // behaves exactly as before) or when the gate forces locked metadata.
    let prefetched = metadata(root);
    let mut fmt_metadata = |_: &Path| prefetched.clone();
    let layers_file: Option<PathBuf> = match (
        &prefetched,
        std::env::var_os("WEFTON_GATE_LOCKED").is_none(),
    ) {
        (Ok(json), true) => write_layers_metadata(json),
        _ => None,
    };
    let mut internal_shared = |name: &str, args: &[String]| {
        if name == "check-layers"
            && let Some(path) = layers_file.as_ref()
        {
            let mut extended = args.to_vec();
            extended.push("--metadata".to_string());
            extended.push(path.to_string_lossy().into_owned());
            return internal(name, &extended);
        }
        internal(name, args)
    };
    let mut results = Vec::new();
    for (name, action) in steps(options.frozen, options.require_all) {
        if options.skip_tests && is_test_step(&name) {
            // Left out on purpose, and said so: a log that silently omits
            // steps could itself be misread as "everything passed".
            results.push((name, "SKIP", 0, 0.0));
            continue;
        }
        let start = Instant::now();
        let code = match action {
            Step::Fmt => crate::fmt_plan::run(root, &mut fmt_metadata, cargo, out),
            Step::Cargo(args) => cargo("cargo", &args, root),
            Step::Internal(args) => internal_shared(&name, &args),
        };
        results.push((
            name,
            if code == 0 { "PASS" } else { "FAIL" },
            code,
            start.elapsed().as_secs_f64(),
        ));
    }
    if let Some(path) = layers_file {
        let _ = std::fs::remove_file(path);
    }
    let failures = results.iter().filter(|(_, _, code, _)| *code != 0).count();
    for (name, verdict, _, seconds) in results {
        let _ = writeln!(out, "STEP {name} {verdict} {seconds:.1}s");
    }
    if failures == 0 {
        let _ = writeln!(out, "check: PASS");
        0
    } else {
        let _ = writeln!(out, "check: FAIL {failures} steps");
        1
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    type Calls = RefCell<Vec<(String, Vec<String>, PathBuf)>>;
    fn exercise(
        fail: bool,
        frozen: bool,
        require_all: bool,
        skip_tests: bool,
    ) -> (i32, String, Calls) {
        let calls = Calls::default();
        let mut cargo = |p: &str, a: &[String], d: &Path| {
            calls.borrow_mut().push((p.into(), a.to_vec(), d.into()));
            i32::from(fail && a[0] == "clippy")
        };
        let mut metadata = |dir: &Path| {
            Ok(format!(
                r#"{{"workspace_members":["p"],"packages":[{{"id":"p","edition":"2021","targets":[{{"src_path":{}}}]}}]}}"#,
                serde_json::to_string(&dir.join("src/main.rs")).unwrap()
            ))
        };
        let mut internal = |n: &str, a: &[String]| {
            calls
                .borrow_mut()
                .push((n.into(), a.to_vec(), PathBuf::new()));
            0
        };
        let mut out = Vec::new();
        let options = Options {
            frozen,
            require_all,
            skip_tests,
        };
        let code = execute(
            options,
            &root(),
            &mut cargo,
            &mut metadata,
            &mut internal,
            &mut out,
        );
        (code, String::from_utf8(out).unwrap(), calls)
    }
    #[test]
    fn check_runs_every_step_after_a_failure() {
        let (c, o, calls) = exercise(true, false, false, false);
        assert_eq!(c, 1);
        assert_eq!(calls.borrow().len(), 18);
        assert!(o.ends_with("check: FAIL 1 steps\n"));
    }
    #[test]
    fn check_all_pass() {
        let (c, o, _) = exercise(false, false, false, false);
        assert_eq!(c, 0);
        assert!(o.ends_with("check: PASS\n"));
        let names: Vec<_> = o
            .lines()
            .filter(|l| l.starts_with("STEP "))
            .map(|l| l.split_whitespace().nth(1).unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "fmt",
                "clippy",
                "test",
                "test-wefton-test-runtime",
                "test-wefton-pdf",
                "check-size",
                "check-layers",
                "check-src",
                "check-acceptance",
                "check-release-features",
                "check-release-public",
                "check-no-script-runtime",
                "check-sandbox-limits",
                "check-test-lang",
                "check-gateway-guards",
                "check-engine-lock",
                "check-printed-commands",
                "check-todo"
            ]
        );
    }
    #[test]
    fn check_frozen_reaches_clippy_and_test() {
        let (_, _, calls) = exercise(false, true, false, false);
        let c = calls.borrow();
        assert!(!c[0].1.contains(&"--frozen".into()));
        assert!(c[1].1.contains(&"--frozen".into()));
        assert!(c[2].1.contains(&"--frozen".into()));
        assert!(c[3].1.contains(&"--frozen".into()));
        assert!(c[4].1.contains(&"--frozen".into()));
    }
    #[test]
    fn check_require_all_reaches_check_layers() {
        let (_, _, calls) = exercise(false, false, true, false);
        assert_eq!(calls.borrow()[6].0, "check-layers");
        // `--require-all` plus the shared metadata file written by `execute`.
        let layers = &calls.borrow()[6].1;
        assert_eq!(layers[0], "--require-all");
        assert_eq!(layers[1], "--metadata");
        assert!(layers[2].ends_with(".json"));
    }
    #[test]
    fn check_cargo_runs_in_workspace_root() {
        let (_, _, calls) = exercise(false, false, false, false);
        assert!(calls.borrow()[..5].iter().all(|c| c.2 == root()));
    }
    #[test]
    fn missing_crates_are_not_a_wrong_lock() {
        assert!(super::engine_crates_missing(
            "error: failed to download `ab_glyph v0.2.32`"
        ));
        assert!(!super::engine_crates_missing(
            "error: the lock file /x/engine/Cargo.lock needs to be updated but --locked was passed"
        ));
        assert!(!super::engine_crates_missing(
            "error: failed to parse manifest"
        ));
    }
    #[test]
    fn check_engine_lock_is_internal() {
        let (_, _, calls) = exercise(false, false, false, false);
        let calls = calls.borrow();
        let engine = calls
            .iter()
            .find(|(name, _, _)| name == "check-engine-lock")
            .unwrap();
        assert!(engine.1.is_empty());
    }
    #[test]
    fn check_rejects_unknown_flag() {
        assert_eq!(run(&["--bad".into()]), 2);
    }
    #[test]
    fn skip_tests_runs_checks_but_marks_test_runs_skip() {
        let (c, o, calls) = exercise(false, true, false, true);
        assert_eq!(c, 0);
        assert!(o.ends_with("check: PASS\n"), "{o}");
        let lines: Vec<_> = o.lines().filter(|l| l.starts_with("STEP ")).collect();
        // Clippy still runs frozen; every internal check still runs.
        assert!(
            lines.iter().any(|l| l.starts_with("STEP clippy PASS")),
            "{o}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("STEP check-test-lang PASS")),
            "{o}"
        );
        // Exactly the three `cargo test` runs are left out, and said so.
        for skipped in ["test", "test-wefton-test-runtime", "test-wefton-pdf"] {
            assert!(
                lines.contains(&format!("STEP {skipped} SKIP 0.0s").as_str()),
                "{o}"
            );
        }
        assert_eq!(lines.len(), 18);
        let spawned = calls.borrow();
        assert!(
            spawned
                .iter()
                .all(|(_, args, _)| args.first().map(String::as_str) != Some("test")),
            "a test run was spawned: {spawned:?}"
        );
        assert!(
            spawned.iter().any(
                |(_, args, _)| args.first().map(String::as_str) == Some("clippy")
                    && args.contains(&"--frozen".to_string())
            ),
            "clippy did not run frozen: {spawned:?}"
        );
    }
    #[test]
    fn skip_tests_still_reports_other_failures() {
        let (c, o, _) = exercise(true, false, false, true);
        assert_eq!(c, 1);
        assert!(o.ends_with("check: FAIL 1 steps\n"), "{o}");
        assert!(o.contains("STEP test SKIP 0.0s\n"), "{o}");
    }
}

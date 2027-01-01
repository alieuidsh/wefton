//! `check-sandbox-limits`: every bubblewrap start runs in a systemd scope
//! with explicit limits and carries the product syscall filter
//! A production file outside the allowlist below that builds a bubblewrap
//! command or spawn request fails this check; an allowlisted file that
//! loses its scope wrap or its filter fails too, as does a file on the
//! must-contain list that loses its seal plumbing.
//!
//! The check reads literal construction (`Command::new` with a bwrap-named
//! program, or a spawn request with a bwrap-named command). Shapes out of
//! reach that need review instead: host `--version` executions that create
//! no sandbox (`init_native::version_runs`, the setup `bwrap --version`
//! probe), launch-list argv built from variables (`check_launch_linux`,
//! which takes its `Scope` as a parameter; sealed by its owning change), the
//! browser (which spawns only through `spawn_bwrap_with_binds`), and
//! confined host git (a shell-wrapped bwrap with a variable program,
//! capped by prlimit instead of a cgroup because the process layer may
//! not depend on the layer that owns scopes; fenced by must-contain).
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 10_000;
const MAX_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;
/// (path relative to the workspace root, scope evidence and filter
/// evidence that must appear in the file, reason).
const ALLOWLIST: [(&str, &str, &str, &str); 9] = [
    (
        "crates/isolation-backends/src/usage_probe.rs",
        "network_files::bind_at_paths",
        ".get_args()",
        "starts nothing: the command only collects the arguments for the network files",
    ),
    (
        "crates/isolation-backends/src/bwrap_launch.rs",
        "wrap_command",
        "SealedFilter",
        "the single sandbox wrapper; its spawns go through a Scope and a filter",
    ),
    (
        "crates/isolation-backends/src/sandbox_canary.rs",
        "spawn_with_scope",
        "SealedFilter",
        "canary sandboxes start scoped with the probe budget and the filter",
    ),
    (
        "crates/isolation-backends/src/linux_bubblewrap.rs",
        "Scope::detect",
        "SealedCommand",
        "turns via the backend plus the sealed usage query",
    ),
    (
        "crates/wefton/src/app_entry/tool_servers.rs",
        "seal_tool_command",
        "SealedCommand",
        "tool servers start sealed with the tool budget and the filter",
    ),
    (
        "crates/code-index/src/parser_child.rs",
        "Scope::detect",
        "SealedCommand",
        "the parser child starts sealed with the probe budget and the filter",
    ),
    (
        "crates/wefton/src/app_entry/runtime_isolated.rs",
        "seal_probe_command",
        "SealedCommand",
        "runtime probes start sealed with the probe budget and the filter",
    ),
    (
        "crates/wefton/src/app_entry/tier2_runtime.rs",
        "PreparedBwrap",
        "SealedFilter",
        "tier-2 turns are sealed requests with the worker role defaults and the filter",
    ),
    (
        "crates/wefton/src/app_entry/n01_login.rs",
        "PreparedBwrap",
        "SealedFilter",
        "the login probe is a sealed request with the probe budget and the filter",
    ),
];
/// (path relative to the workspace root, two seal evidences that must
/// appear in the file, reason). These files build no bubblewrap command
/// literally, but a seal flows through them, or they hold the one fenced
/// launch without a scope.
const MUST_CONTAIN: [(&str, &str, &str, &str); 4] = [
    (
        "crates/process/src/bounded/mod.rs",
        "run_bounded_with_hook",
        "SpawnHook",
        "decomposed seals arm their filter through the bounded spawn hook",
    ),
    (
        "crates/transports/src/acp_open.rs",
        "with_spawn_controls",
        "SpawnControls",
        "the catalog probe carries the seal's filter into the transport",
    ),
    (
        "crates/transports/src/acp_transport.rs",
        "spawn_controls",
        "with_spawn_controls",
        "the catalog probe spawns with the seal's filter in its controls",
    ),
    (
        "crates/process/src/host_git/workspace.rs",
        "--seccomp",
        "prlimit",
        "confined host git keeps its filter and its prlimit caps (no scope: dependency rule)",
    ),
];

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
                    let _ = writeln!(out, "FAIL check-sandbox-limits --root needs a value");
                    return Err(2);
                };
                root = value.into();
                i += 2;
            }
            _ => {
                let _ = writeln!(
                    out,
                    "FAIL check-sandbox-limits unknown argument {}",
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
            "PASS check-sandbox-limits {} production files scanned",
            files.len()
        );
        0
    } else {
        for violation in &violations {
            let _ = writeln!(out, "FAIL check-sandbox-limits {violation}");
        }
        let _ = writeln!(
            out,
            "FAIL check-sandbox-limits {} unscoped bubblewrap start(s) found",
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

/// Test files are not production: `*_tests.rs`, `*_test.rs`, `tests.rs`,
/// and anything under a `tests/` directory.
fn is_test_file(rel: &str) -> bool {
    rel.contains("/tests/")
        || rel.rsplit('/').next().is_some_and(|name| {
            name.ends_with("_tests.rs") || name.ends_with("_test.rs") || name == "tests.rs"
        })
}

/// A line that starts test-only code: a `#[cfg(...)]` with a `test`
/// predicate (`cfg(test)` or a combinator), or a bare `#[test]` item in a
/// file without a test module. Feature names that merely contain "test"
/// (`test-runtime`) do not match.
fn starts_test_item(trimmed: &str) -> bool {
    if trimmed.starts_with("#[test") || trimmed.starts_with("#[tokio::test") {
        return true;
    }
    if !trimmed.starts_with("#[cfg(") {
        return false;
    }
    let flat: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    flat.contains("cfg(test)")
        || flat.contains("(test,")
        || flat.contains(",test,")
        || flat.contains(",test)")
}

/// True per line for production lines: test regions are skipped the
/// same way for constructions and for evidence.
fn production_mask(lines: &[&str]) -> Vec<bool> {
    let mut mask = vec![true; lines.len()];
    let mut test_brace_balance: Option<i64> = None;
    let mut pending_test = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if starts_test_item(trimmed) {
            pending_test = true;
        }
        let mut skip = false;
        let delta = line.matches('{').count() as i64 - line.matches('}').count() as i64;
        if pending_test && test_brace_balance.is_none() && delta > 0 {
            test_brace_balance = Some(delta);
            pending_test = false;
            skip = true;
        } else if let Some(balance) = test_brace_balance {
            let next = balance + delta;
            if next <= 0 {
                test_brace_balance = None;
                skip = !pending_test;
                pending_test = false;
            } else {
                test_brace_balance = Some(next);
                skip = true;
            }
        } else if pending_test {
            skip = true;
        }
        mask[index] = !skip;
    }
    mask
}

/// A line that carries no evidence: a comment or an import.
fn carries_no_evidence(trimmed: &str) -> bool {
    let code = trimmed.strip_prefix("pub ").unwrap_or(trimmed);
    code.starts_with("//") || code.starts_with("use ") || code.starts_with("use\t")
}

/// Returns (1-based line number, trimmed line) for each bubblewrap
/// construction outside test regions that is not allowlisted, plus one
/// synthetic row per allowlisted file that lost its scope or filter
/// evidence, plus one per must-contain file that lost its plumbing.
/// Comments, `use` lines and tests count as no evidence.
fn violations_in(rel: &str, text: &str) -> Vec<(usize, String)> {
    if is_test_file(rel) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let allowlisted = ALLOWLIST.iter().find(|(path, _, _, _)| *path == rel);
    let lines: Vec<&str> = text.lines().collect();
    let prod = production_mask(&lines);
    for (index, line) in lines.iter().enumerate() {
        if !prod[index] || allowlisted.is_some() {
            continue;
        }
        if builds_bwrap_command_window(&lines, index) || builds_bwrap_request(line) {
            found.push((index + 1, line.trim().to_owned()));
        }
    }
    let evidence: Vec<&str> = lines
        .iter()
        .zip(prod.iter())
        .filter(|(line, keep)| **keep && !carries_no_evidence(line.trim()))
        .map(|(line, _)| *line)
        .collect();
    let evidence = evidence.join("\n");
    if let Some((_, scope_evidence, filter_evidence, _)) = allowlisted {
        if !evidence.contains(scope_evidence) {
            found.push((1, format!("scope evidence {scope_evidence:?} is gone")));
        }
        if !evidence.contains(filter_evidence) {
            found.push((1, format!("filter evidence {filter_evidence:?} is gone")));
        }
    }
    if let Some((_, must, must_also, _)) = MUST_CONTAIN.iter().find(|(path, _, _, _)| *path == rel)
    {
        if !evidence.contains(must) {
            found.push((1, format!("seal plumbing {must:?} is gone")));
        }
        if !evidence.contains(must_also) {
            found.push((1, format!("seal plumbing {must_also:?} is gone")));
        }
    }
    found
}

fn builds_bwrap_command(line: &str) -> bool {
    line.contains("Command::new(")
        && (line.contains("bwrap") || line.contains("Bwrap") || line.contains("bubblewrap"))
}

/// A `Command::new` call, even over several lines: read to the
/// closing paren, at most five lines down.
fn builds_bwrap_command_window(lines: &[&str], index: usize) -> bool {
    if builds_bwrap_command(lines[index]) {
        return true;
    }
    if !lines[index].contains("Command::new(") {
        return false;
    }
    let mut window = String::new();
    for next in lines.iter().skip(index).take(5) {
        window.push_str(next);
        window.push('\n');
        if next.contains(')') {
            break;
        }
    }
    window.contains("bwrap") || window.contains("Bwrap") || window.contains("bubblewrap")
}

/// A spawn request naming bubblewrap as its command (`command: <bwrap>`).
/// Request-path launches never touch `Command::new`, so the tier-2 port
/// and the login probe hid from the command shape until the scoped path
/// sealed them too.
fn builds_bwrap_request(line: &str) -> bool {
    line.contains("command:") && line.contains("bwrap") && !line.contains("Command::new(")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_raw_bwrap_construction_forms() {
        let text = "let a = Command::new(\"bwrap\");\nlet b = Command::new(bwrap_path);\nlet c = Command::new(&self.bwrap);";
        assert_eq!(violations_in("crates/x/src/lib.rs", text).len(), 3);
    }

    #[test]
    fn ignores_path_literals_configs_and_fixtures() {
        let text = "let argv = [\"/usr/bin/bwrap\", \"--ro-bind\"];\nconst BWRAP: &str = r#\"{\"executable\":\"/usr/bin/bwrap\"}\"#;\nlet bwrap = Path::new(\"/usr/bin/bwrap\");";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn ignores_plain_commands_and_reviews() {
        let text = "Command::new(&program)\nCommand::new(path)\n// bubblewrap is reviewed here\nlet scope = plan.scope;";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn skips_test_files() {
        let text = "let _ = Command::new(\"bwrap\");";
        assert!(violations_in("crates/x/src/foo_tests.rs", text).is_empty());
        assert!(violations_in("crates/x/src/tests.rs", text).is_empty());
        assert!(!violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn skips_cfg_test_combinators_but_not_test_features() {
        let gated = "#[cfg(all(test, target_os = \"linux\"))]\nmod t {\n    let _ = Command::new(\"bwrap\");\n}";
        assert!(violations_in("crates/x/src/lib.rs", gated).is_empty());
        let feature = "#[cfg(not(feature = \"test-runtime\"))]\nfn f() {\n    let _ = Command::new(\"bwrap\");\n}";
        assert_eq!(violations_in("crates/x/src/lib.rs", feature).len(), 1);
    }

    #[test]
    fn allowlist_needs_its_evidence() {
        let rel = "crates/wefton/src/app_entry/tool_servers.rs";
        assert!(
            violations_in(
                rel,
                "seal_tool_command\nSealedCommand\nCommand::new(\"/usr/bin/bwrap\")"
            )
            .is_empty()
        );
        assert_eq!(
            violations_in(rel, "Command::new(\"/usr/bin/bwrap\")").len(),
            2
        );
        assert_eq!(
            violations_in(rel, "seal_tool_command\nCommand::new(\"/usr/bin/bwrap\")").len(),
            1
        );
    }

    #[test]
    fn flags_bwrap_spawn_requests() {
        let text = "command: self.bwrap.to_string_lossy().into_owned(),";
        assert_eq!(violations_in("crates/x/src/lib.rs", text).len(), 1);
        let login = "command: bwrap.to_str()?.into(),";
        assert_eq!(violations_in("crates/x/src/lib.rs", login).len(), 1);
    }

    #[test]
    fn ignores_non_bwrap_requests() {
        let text = "command: self.config.command.clone(),\ncommand: \"/bin/sh\".into(),";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn evidence_ignores_comments_uses_and_tests() {
        let rel = "crates/wefton/src/app_entry/tool_servers.rs";
        let none = "// seal_tool_command\nuse crate::SealedCommand;\n#[cfg(test)]\nmod t {\nseal_tool_command\nSealedCommand\n}";
        assert_eq!(violations_in(rel, none).len(), 2);
        let code = "fn f() {\nseal_tool_command\nSealedCommand\n}";
        assert!(violations_in(rel, code).is_empty());
    }

    #[test]
    fn linux_bubblewrap_is_asked_for_the_type_it_uses() {
        let rel = "crates/isolation-backends/src/linux_bubblewrap.rs";
        assert!(violations_in(rel, "Scope::detect\nSealedCommand").is_empty());
        assert_eq!(violations_in(rel, "Scope::detect\nSealedFilter").len(), 1);
    }

    #[test]
    fn flags_multiline_bwrap_construction() {
        let split = "let cmd = Command::new(\n\"bwrap\",\n);";
        assert_eq!(violations_in("crates/x/src/lib.rs", split).len(), 1);
        let plain = "let cmd = Command::new(\n\"sh\",\n);";
        assert!(violations_in("crates/x/src/lib.rs", plain).is_empty());
    }

    #[test]
    fn must_contain_needs_its_plumbing() {
        let rel = "crates/transports/src/acp_open.rs";
        assert!(violations_in(rel, "with_spawn_controls\nSpawnControls").is_empty());
        assert_eq!(violations_in(rel, "build_transport").len(), 2);
        let git = "crates/process/src/host_git/workspace.rs";
        assert!(violations_in(git, "--seccomp\nprlimit").is_empty());
        assert_eq!(violations_in(git, "--seccomp").len(), 1);
    }

    #[test]
    fn skips_cfg_test_modules() {
        let text = "#[cfg(test)]\nmod tests {\n    let _ = Command::new(\"bwrap\");\n}\nlet _ = Command::new(\"sh\");";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn skips_bare_test_items() {
        let text = "#[test]\nfn real() {\n    let _ = Command::new(\"bwrap\");\n}";
        assert!(violations_in("crates/x/src/lib.rs", text).is_empty());
    }

    #[test]
    fn rejects_unknown_root_flag_value() {
        let mut out = Vec::new();
        assert_eq!(run_with(&["--root".to_string()], &mut out), 2);
    }

    #[test]
    fn workspace_tip_has_no_unscoped_bwrap_start() {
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
}

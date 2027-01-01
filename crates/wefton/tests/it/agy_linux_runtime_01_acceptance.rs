//! ACCEPTANCE:

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::harness::cli::run_installed_setup;

const CANONICAL: &str = "google.agy";
const SPELLINGS: &[&str] = &["google.agy", "agy", "community.agy"];

fn sandbox_fixtures(root: &Path) {
    let sandbox = root.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(
        sandbox.join("approved-roots.json"),
        serde_json::json!({"write":[root],"read_only":[]}).to_string(),
    )
    .unwrap();
    std::fs::write(sandbox.join("git-metadata.json"), br#"{"git":false}"#).unwrap();
    #[cfg(target_os = "linux")]
    crate::harness::cli::seed_settled_sandbox_authorization(root);
    std::fs::write(
        root.join("sandbox.json"),
        serde_json::json!({
            "runtime":"bubblewrap", "executable":"/usr/bin/bwrap",
            "write":[root], "read_only":[]
        })
        .to_string(),
    )
    .unwrap();
}

fn run_setup(
    data_dir: &Path,
    scratch: &Path,
    spelling: &str,
    equals_form: bool,
) -> (String, String, Option<i32>) {
    let binary = scratch.join("probe-input.exe");
    std::fs::write(&binary, b"fixture-bytes").unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command.current_dir(scratch);
    command.args(["setup", "--actor", "human:test"]);
    if equals_form {
        command.arg(format!("--runtime={spelling}"));
    } else {
        command.args(["--runtime", spelling]);
    }
    command.arg("--runtime-binary");
    command.arg(&binary);
    command.arg("--data-dir").arg(data_dir);
    let output = run_installed_setup(&mut command, Duration::from_secs(120));
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        output.status.code(),
    )
}

fn installed_setup(
    spelling: &str,
    equals_form: bool,
) -> (tempfile::TempDir, String, String, Option<i32>) {
    let data = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    sandbox_fixtures(data.path());
    let (stdout, stderr, code) = run_setup(data.path(), scratch.path(), spelling, equals_form);
    (data, stdout, stderr, code)
}

fn refused_line(stdout: &str, needle: &str) -> String {
    stdout
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or("")
        .to_owned()
}

fn assert_no_commit(data: &tempfile::TempDir, out: &str) {
    assert!(
        !data.path().join("context.json").exists(),
        "refused setup must not commit context.json: {out}"
    );
    assert!(
        !data.path().join("runtimes").exists(),
        "refused setup must not copy a runtime into the data dir: {out}"
    );
}

fn installed_alias_runs_offered_refusal() {
    let (runs, equals) = std::thread::scope(|scope| {
        let runs: Vec<_> = SPELLINGS
            .iter()
            .map(|spelling| scope.spawn(move || installed_setup(spelling, false)))
            .collect();
        let equals = scope.spawn(|| installed_setup("agy", true));
        (
            runs.into_iter()
                .map(|run| run.join().unwrap())
                .collect::<Vec<_>>(),
            equals.join().unwrap(),
        )
    });
    let mut answers = Vec::new();
    for (spelling, (data, stdout, stderr, code)) in SPELLINGS.iter().zip(runs) {
        let out = format!("{stdout}\n{stderr}");
        assert_eq!(code, Some(3), "setup --runtime {spelling}: {out}");
        assert!(
            out.contains("\"runtime\":\"google.agy\"")
                || out.contains("\"runtime\": \"google.agy\""),
            "setup --runtime {spelling} must name the canonical id: {out}"
        );
        assert!(
            out.contains("\"status\":\"refused\"") || out.contains("\"status\": \"refused\""),
            "setup --runtime {spelling} must refuse the mismatched fixture binary: {out}"
        );
        assert!(
            out.contains("selected_launch_unverified"),
            "setup --runtime {spelling} must keep the refusal reason: {out}"
        );
        assert_no_commit(&data, &out);
        answers.push(refused_line(&stdout, CANONICAL));
    }
    assert_eq!(
        answers[1], answers[0],
        "`agy` and `google.agy` must give the same answer"
    );
    assert_eq!(
        answers[2], answers[0],
        "`community.agy` and `google.agy` must give the same answer"
    );

    let (_, equals_stdout, _, equals_code) = equals;
    assert_eq!(equals_code, Some(3), "{equals_stdout}");
    assert_eq!(
        refused_line(&equals_stdout, CANONICAL),
        answers[0],
        "`--runtime=agy` must give the same answer"
    );
}

/// Off Linux, agy has no reviewed executable: every spelling gets the same
/// bilingual platform refusal from the admission entry (which no longer
/// needs a list file to judge a runtime).
fn installed_alias_is_refused_on_this_platform() {
    let mut answers = Vec::new();
    for spelling in SPELLINGS {
        let (data, stdout, stderr, code) = installed_setup(spelling, false);
        let out = format!("{stdout}\n{stderr}");
        assert_eq!(code, Some(1), "setup --runtime {spelling}: {out}");
        assert!(
            out.contains("\"reason\":\"runtime_platform_unreviewed\"")
                || out.contains("\"reason\": \"runtime_platform_unreviewed\""),
            "setup --runtime {spelling} must be refused for this platform: {out}"
        );
        assert!(out.contains("\"messageZh\""), "{out}");
        assert_no_commit(&data, &out);
        answers.push(refused_line(&stdout, "runtime_platform_unreviewed"));
    }
    assert_eq!(
        answers[1], answers[0],
        "`agy` and `google.agy` must give the same answer"
    );
    assert_eq!(
        answers[2], answers[0],
        "`community.agy` and `google.agy` must give the same answer"
    );
}

#[test]
fn agy_linux_01_alias_resolution() {
    if cfg!(target_os = "linux") {
        installed_alias_runs_offered_refusal();
    } else {
        installed_alias_is_refused_on_this_platform();
    }

    let mut profiles = Vec::new();
    let mut manifests = Vec::new();
    for spelling in SPELLINGS {
        let profile = wefton_transports::acp_profiles::profile_for(spelling)
            .unwrap_or_else(|| panic!("no transport profile for {spelling}"));
        assert_eq!(profile.id, "agy", "{spelling}");
        profiles.push(profile);
        let manifest = wefton_transports::acp_manifest::manifest_for(spelling)
            .unwrap_or_else(|| panic!("no ACP manifest for {spelling}"));
        assert_eq!(manifest.id, CANONICAL, "{spelling}");
        manifests.push(manifest);
    }
    assert_eq!(profiles[1], profiles[0]);
    assert_eq!(profiles[2], profiles[0]);
    assert_eq!(manifests[1], manifests[0]);
    assert_eq!(manifests[2], manifests[0]);
}

fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(|path| path.parent())
        .expect("crates/wefton sits two levels under the workspace root")
        .to_path_buf();
    assert!(root.join("Cargo.toml").is_file(), "{}", root.display());
    root
}

fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>, remaining: &mut usize, depth: usize) {
    assert!(depth < 64, "source tree is too deep: {}", dir.display());
    let entries = std::fs::read_dir(dir).unwrap_or_else(|_| panic!("{}", dir.display()));
    for entry in entries {
        assert!(*remaining > 0, "source tree exceeds entry limit");
        *remaining -= 1;
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        assert!(
            !kind.is_symlink(),
            "source tree contains a symlink: {}",
            path.display()
        );
        if kind.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            collect_sources(&path, out, remaining, depth + 1);
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext == "rs" || ext == "json")
        {
            out.push(path);
        }
    }
}

fn read_source(path: &Path) -> String {
    use std::io::Read;
    const LIMIT: u64 = 4 * 1024 * 1024;
    let file = std::fs::File::open(path).unwrap();
    assert!(
        file.metadata().unwrap().is_file(),
        "not a file: {}",
        path.display()
    );
    let mut text = String::new();
    let bytes = file.take(LIMIT + 1).read_to_string(&mut text).unwrap();
    assert!(
        bytes as u64 <= LIMIT,
        "source exceeds limit: {}",
        path.display()
    );
    text
}

#[test]
fn agy_alias_scan_enforces_limits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("source.rs");
    std::fs::write(&file, vec![b'x'; 4 * 1024 * 1024 + 1]).unwrap();
    assert!(std::panic::catch_unwind(|| read_source(&file)).is_err());
    assert!(
        std::panic::catch_unwind(|| { collect_sources(dir.path(), &mut Vec::new(), &mut 0, 0) })
            .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&file, dir.path().join("link.rs")).unwrap();
        assert!(
            std::panic::catch_unwind(|| {
                collect_sources(dir.path(), &mut Vec::new(), &mut 100, 0)
            })
            .is_err()
        );
    }
}

fn is_test_file(path: &str) -> bool {
    if path.contains("/tests/") || path.contains("/fixtures/") {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
}

struct Hit {
    file: String,
    line_no: usize,
    line: String,
    reviewed: bool,
    tests_line: Option<usize>,
}

fn scan(root: &Path, needle: &str) -> Vec<Hit> {
    let mut files = Vec::new();
    let mut remaining = 30_000;
    for top in ["crates", "assets"] {
        collect_sources(&root.join(top), &mut files, &mut remaining, 0);
    }
    files.sort();
    let mut hits = Vec::new();
    for file in files {
        let text = read_source(&file);
        let tests_line = text
            .lines()
            .position(|line| line.contains("mod tests"))
            .map(|n| n + 1);
        let mut previous = "";
        for (index, line) in text.lines().enumerate() {
            if line.contains(needle) {
                hits.push(Hit {
                    file: file
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    line_no: index + 1,
                    line: line.trim().to_owned(),
                    tests_line,
                    reviewed: previous
                        .trim()
                        .strip_prefix("// agy-alias-reviewed: ")
                        .is_some_and(|reason: &str| !reason.trim().is_empty()),
                });
                assert!(hits.len() <= 250_000, "too many alias hits");
            }
            previous = line;
        }
    }
    hits
}

fn quote(hits: &[Hit]) -> String {
    hits.iter()
        .map(|hit| {
            let Hit {
                file,
                line_no,
                line,
                ..
            } = hit;
            format!("{file}:{line_no}: {line}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn describe(hit: &Hit) -> String {
    let Hit {
        file,
        line_no,
        line,
        ..
    } = hit;
    format!("{file}:{line_no}: {line}")
}

fn is_alias_row(hit: &Hit) -> bool {
    hit.file == "crates/contracts/src/runtime_list/aliases.rs"
        || (hit.file == "assets/runtimes/runtime_records.json"
            && hit.line.trim_start().starts_with("\"legacy_ids\": "))
}

#[test]
fn agy_linux_01_alias_grep() {
    let root = workspace_root();

    let dotted = scan(&root, "community.agy");
    assert!(!dotted.is_empty(), "expected alias-table hits");
    let mut bad = Vec::new();
    for hit in &dotted {
        if !is_alias_row(hit) && !is_test_file(&hit.file) {
            bad.push(describe(hit));
        }
    }
    assert!(
        bad.is_empty(),
        "`community.agy` outside the alias table and tests:\n{}\n--- full match list ---\n{}",
        bad.join("\n"),
        quote(&dotted)
    );

    let bare = scan(&root, "\"agy\"");
    assert!(!bare.is_empty(), "expected alias-table hits");
    let mut bad = Vec::new();
    let mut login_health_hits = 0;
    let mut registry_hits = 0;
    let mut reviewed_files = std::collections::BTreeSet::new();
    for hit in &bare {
        if is_alias_row(hit) || is_test_file(&hit.file) {
            continue;
        }
        match hit.file.as_str() {
            // The shipped registry names the real `agy` binary in the agy
            // discovery command, like the other short binary names there.
            "assets/runtimes/registry.json" => registry_hits += 1,
            "crates/sign-in/src/login_health.rs" => {
                assert!(
                    hit.line.contains("copilot"),
                    "unexpected login_health.rs match: {}",
                    describe(hit)
                );
                login_health_hits += 1;
            }
            "crates/transports/src/acp_profiles.rs" => {
                let tests_line = hit.tests_line.expect("unit tests module");
                assert!(
                    hit.line_no > tests_line,
                    "production `agy` in acp_profiles.rs: {}",
                    describe(hit)
                );
            }
            // NOPIN2's namespace unit test names the short spelling the
            // production resolver must map; production lines stay banned.
            "crates/usage/src/pacing_compose/quota/model_group.rs" => {
                let tests_line = hit.tests_line.expect("unit tests module");
                assert!(
                    hit.line_no > tests_line,
                    "production `agy` in model_group.rs: {}",
                    describe(hit)
                );
            }
            _ if hit.reviewed => {
                reviewed_files.insert(hit.file.as_str());
            }
            _ => bad.push(describe(hit)),
        }
    }
    assert!(
        bad.is_empty(),
        "bare `agy` outside the alias table, tests and short-id sites:\n{}\n--- full match list ---\n{}",
        bad.join("\n"),
        quote(&bare)
    );
    assert_eq!(login_health_hits, 0, "{}", quote(&bare));
    for required in [
        "crates/host-state/src/agent_codex.rs",
        "crates/transports/src/acp_config.rs",
        "crates/wefton/src/app_entry/runtime_factories.rs",
    ] {
        assert!(
            reviewed_files.contains(required),
            "missing reviewed site: {required}"
        );
    }
    assert_eq!(registry_hits, 1, "{}", quote(&bare));

    let profiles = wefton_contracts::runtime_start::acp_profiles();
    let agy: Vec<&serde_json::Value> = profiles
        .iter()
        .filter(|manifest| {
            let id = manifest["id"].as_str().unwrap_or("");
            let legacy = manifest["legacy_ids"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            id.contains("agy")
                || legacy
                    .iter()
                    .any(|entry| entry.as_str().is_some_and(|entry| entry.contains("agy")))
        })
        .collect();
    assert_eq!(agy.len(), 1, "one agy manifest, no second entry");
    assert_eq!(agy[0]["id"], CANONICAL);
    assert_eq!(
        agy[0]["legacy_ids"],
        serde_json::json!(["agy", "community.agy"])
    );

    let releases: Vec<serde_json::Value> = serde_json::from_str(&read_source(
        &root.join("crates/artifacts/data/reviewed_releases.json"),
    ))
    .unwrap();
    assert!(
        releases.iter().any(|row| row["runtime_id"] == CANONICAL),
        "reviewed_releases.json must keep the canonical agy row"
    );
    let coverage: serde_json::Value = serde_json::from_str(&read_source(
        &root.join("crates/artifacts/data/reviewed_release_coverage.json"),
    ))
    .unwrap();
    let entries = coverage["runtimes"].as_array().cloned().unwrap_or_default();
    assert!(
        entries.iter().any(|row| row["runtime_id"] == CANONICAL),
        "reviewed_release_coverage.json must keep the canonical agy entry"
    );

    let offered: Vec<serde_json::Value> = serde_json::from_str(&read_source(
        &root.join("crates/transports/data/reviewed_runtimes.json"),
    ))
    .unwrap();
    let agy_rows: Vec<&serde_json::Value> = offered
        .iter()
        .filter(|row| {
            row["runtime_id"]
                .as_str()
                .is_some_and(|id| id.contains("agy"))
        })
        .collect();
    assert_eq!(agy_rows.len(), 1, "one reviewed agy row, no second entry");
    assert_eq!(agy_rows[0]["runtime_id"], CANONICAL);
    assert_eq!(agy_rows[0]["runtime_version"], "1.6.7");
    assert_eq!(
        wefton_transports::runtime_identity::production_table()
            .lookup(CANONICAL)
            .unwrap()
            .runtime_version,
        "1.6.7"
    );
    assert_eq!(
        agy_rows[0]["binary_hash"],
        "aecc6f5f38c7b8176a3b8ce4e5bf43f400a07a23d81cd892cb24cfcf73ab2eb6"
    );
    assert_eq!(agy_rows[0]["protocol_id"], "google.agy.print.v1");

    let (dotted_hits, bare_hits) = (dotted.len(), bare.len());
    eprintln!(
        "alias-grep: {dotted_hits} community.agy hits, {bare_hits} bare hits; manifest id {CANONICAL}"
    );
}

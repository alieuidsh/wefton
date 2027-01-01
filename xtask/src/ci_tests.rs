//! The public matrix. Nextest owns selection, including ignored tests,
//! partitions and exclusions. Compare its selected IDs with its JUnit IDs.
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Id = (String, String);
type Tests = BTreeSet<Id>;
const SKIPS: &str = include_str!("../ci-skips.txt");
const BASE: &str = "wefton/test-runtime";
const PDF: &str = "wefton/test-runtime,wefton/pdf";
const CORE: &str = "not test(rtpinid_ff_binary_) and not test(real_iso_) and not test(stall_zero_real_) and not test(review_no_engine_)";
const REAL: &str = "test(real_iso_)";

// Each class gets its own nextest list, so overlapping classes also fail parity.
const GATE: &[(&str, &str)] = &[
    ("test(rtpinid_ff_binary_)", "reviewed fixture binary"),
    ("test(stall_zero_real_)", "controller watchdog timing"),
    ("test(review_no_engine_)", "gate review environment"),
];
const REALISO_EXCLUDED: &[(&str, &str)] = &[
    (
        "binary_id(=wefton::it) & test(/^desktop_env_acceptance::/)",
        "live desktop session",
    ),
    (
        "binary_id(=wefton-desktop::it) & test(/^live::/)",
        "desktop binaries",
    ),
    (
        "binary_id(=wefton::it) & test(/^desktop_switch_acceptance::real_iso_desktop_/)",
        "live desktop session",
    ),
    (
        "binary_id(=wefton::it) & test(=real_iso_redteam::bigpack::real_iso_worker_copy_measures_three_gb_and_three_hundred_thousand_commits)",
        "3 GB history copy",
    ),
];
// Other ignored tests run serially alongside rustdoc unless explicitly classified.
const MANUAL: &[(&str, &str)] = &[
    (
        "binary_id(=wefton-isolation-backends::it) & test(/^desktop_sandbox_acceptance::/)",
        "desktop and X tools",
    ),
    (
        "binary_id(=wefton-library::real_parts) | binary_id(=wefton-library::udb14_npu)",
        "staged models, native runtime or NPU",
    ),
    (
        "test(=ea_tree::linux::delegated_cgroup_placement_requires_host_configuration)",
        "delegated cgroup",
    ),
    (
        "test(=linux_prod_path::hidden_files::wsl_hidden_project_files_on_a_windows_drive)",
        "mounted Windows drive",
    ),
    (
        "test(=int_rt_transport_grok_smoke::real_call_smoke_grok)",
        "vendor sign-in",
    ),
    (
        "test(/^testclock2_load::/)",
        "pi archive and dedicated load host",
    ),
    (
        "test(=app_entry::execution_inputs::real_graph_session_reaches_held_owner)",
        "ignored pending authorization update",
    ),
    (
        "test(=win_mxc_os::win_space_acl::tests::portable_identity_rejects_reused_inode)",
        "known inode reuse limitation",
    ),
    ("test(=acceptance::acceptance_pending)", "empty placeholder"),
];

fn sets() -> Vec<String> {
    (1..=4)
        .map(|i| format!("core-{i}of4"))
        .chain((1..=12).map(|i| format!("realiso-{i}of12")))
        .chain(["pdf-only".into(), "doctests".into()])
        .collect()
}

fn excluding(base: &str, classes: &[(&str, &str)]) -> String {
    classes
        .iter()
        .fold(base.into(), |s, (filter, _)| format!("{s} & !({filter})"))
}

fn scope(features: &str, ignored: &str) -> Vec<String> {
    let build = ["--frozen", "--workspace", "--features", features];
    build
        .into_iter()
        .chain(["--run-ignored", ignored])
        .map(String::from)
        .collect()
}

fn selection(features: &str, ignored: &str, filter: &str) -> Vec<String> {
    let mut args = scope(features, ignored);
    args.extend(["-E".into(), filter.into()]);
    args
}

fn profile(name: &str) -> &'static str {
    if name.starts_with("realiso-") || name == "doctests" {
        "ci-real-iso"
    } else {
        "default"
    }
}

fn exact(tests: &Tests) -> Result<String> {
    let mut filters = Vec::new();
    for (binary, test) in tests {
        for part in [binary, test] {
            if part.is_empty()
                || !part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_:./-".contains(c))
            {
                return Err(format!("invalid test path: {part:?}").into());
            }
        }
        filters.push(format!("(binary_id(={binary}) & test(={test}))"));
    }
    if filters.is_empty() {
        return Err("empty selection".into());
    }
    Ok(filters.join(" | "))
}

fn arguments(name: &str, pdf: &Tests) -> Result<Vec<String>> {
    if name == "pdf-only" {
        return Ok(selection(PDF, "all", &exact(pdf)?));
    }
    let mut args = if name == "doctests" {
        selection(BASE, "only", &excluding(CORE, MANUAL))
    } else if name.starts_with("realiso-") {
        selection(BASE, "all", &excluding(REAL, REALISO_EXCLUDED))
    } else {
        selection(BASE, "default", CORE)
    };
    args.extend(["-P".into(), profile(name).into()]);
    if let Some((_, part)) = name.split_once('-') {
        let part = part.replace("of", "/");
        args.extend(["--partition".into(), format!("hash:{part}")]);
    }
    Ok(args)
}

fn bounded(reader: impl Read, limit: u64) -> Result<String> {
    let mut text = String::new();
    if reader.take(limit + 1).read_to_string(&mut text)? as u64 > limit {
        return Err(format!("output exceeds {limit} bytes").into());
    }
    Ok(text)
}

// stderr streams to the job log. Close the pipe at the limit and reap only our child.
fn cargo(cmd: &mut Command) -> Result<(std::process::ExitStatus, String)> {
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let pipe = child.stdout.take().ok_or("no cargo stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(bounded(pipe, 64 << 20).map_err(|e| e.to_string()));
    });
    let end = Instant::now() + Duration::from_secs(5400);
    loop {
        if let Some(status) = child.try_wait()? {
            let text = rx.recv_timeout(Duration::from_secs(5))??;
            return Ok((status, text));
        }
        if Instant::now() >= end {
            if child.id() > 1 {
                child.kill()?;
                child.wait()?;
            }
            return Err("cargo timed out".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn selected(json: &str, universe: bool) -> Result<Tests> {
    let value: serde_json::Value = serde_json::from_str(json)?;
    let suites = value["rust-suites"]
        .as_object()
        .ok_or("missing rust-suites")?;
    let mut tests = Tests::new();
    let mut count = 0;
    for (binary, suite) in suites {
        match suite["status"].as_str() {
            Some("listed") => (),
            // A binary_id filter can discard an entire binary before enumeration.
            Some("skipped") if !universe => continue,
            _ => return Err(format!("unlisted suite {binary}").into()),
        }
        for (name, case) in suite["testcases"].as_object().ok_or("missing testcases")? {
            count += 1;
            match case["filter-match"]["status"].as_str() {
                Some("matches") => {
                    tests.insert((binary.clone(), name.clone()));
                }
                Some("mismatch") if !universe => (),
                _ => return Err(format!("bad filter-match: {binary} {name}").into()),
            }
        }
    }
    if (universe && tests.is_empty()) || value["test-count"].as_u64() != Some(count) {
        return Err("empty or incomplete workspace list".into());
    }
    Ok(tests)
}

fn list(args: &[String]) -> Result<Tests> {
    let (status, json) = cargo(
        Command::new("cargo")
            .args(["nextest", "list", "--message-format", "json"])
            .args(args),
    )?;
    if !status.success() {
        return Err(format!("nextest list failed: {args:?}").into());
    }
    selected(&json, !args.iter().any(|a| a == "-E"))
}

fn claim(left: &mut Tests, label: &str, tests: Tests) -> Result<()> {
    println!("{label}: {} tests", tests.len());
    if tests.is_empty() {
        return Err(format!("empty set: {label}").into());
    }
    for id in tests {
        if !left.remove(&id) {
            return Err(format!("duplicate or unknown test in {label}: {id:?}").into());
        }
    }
    Ok(())
}

fn complete(left: &Tests) -> Result<()> {
    if let Some(id) = left.first() {
        return Err(format!("{} tests missing, first: {id:?}", left.len()).into());
    }
    Ok(())
}

fn parity() -> Result<()> {
    let mut left = list(&scope(BASE, "all"))?;
    let pdf = &list(&scope(PDF, "all"))? - &left;
    left.extend(pdf.clone());
    let total = left.len();
    for id in known(SKIPS)?.keys() {
        if !left.contains(id) {
            return Err(format!("unknown skip list test {id:?}").into());
        }
    }
    for name in sets() {
        claim(&mut left, &name, list(&arguments(&name, &pdf)?)?)?;
    }
    for (classes, ignored, prefix) in [
        (GATE, "all", "all()"),
        (REALISO_EXCLUDED, "all", REAL),
        (MANUAL, "only", "all()"),
    ] {
        for (filter, reason) in classes {
            let tests = list(&selection(BASE, ignored, &format!("{prefix} & ({filter})")))?;
            if tests.is_empty()
                && *filter != "test(stall_zero_real_)"
                && *filter != "test(review_no_engine_)"
            {
                return Err(format!("empty exclusion: {filter}").into());
            }
            if !tests.is_empty() {
                for (binary, test) in &tests {
                    println!("NOT RUN {binary} {test}: {reason}");
                }
                claim(&mut left, reason, tests)?;
            }
        }
    }
    complete(&left)?;
    docs(false)?;
    println!("ci-tests parity: sum: {total}\nci-tests parity: OK");
    Ok(())
}

// Nextest does not enumerate rustdoc. Require the same nonempty set of
// examples from rustdoc's own list and run, including compile-fail examples.
fn docs(run: bool) -> Result<()> {
    let command = |args: &[&str]| {
        let mut cmd = Command::new("cargo");
        cmd.args(["test", "--doc", "--frozen", "--workspace", "--no-fail-fast"])
            .args(["--features", BASE, "--"]);
        cargo(cmd.args(args))
    };
    let (status, text) = command(&["--list"])?;
    let mut names: Vec<_> = text
        .lines()
        .filter_map(|s| s.strip_suffix(": test"))
        .collect();
    if !status.success() || names.is_empty() {
        return Err("failed or empty rustdoc list".into());
    }
    println!("rustdoc: {} examples", names.len());
    if run {
        names.sort_unstable();
        let (status, result) = command(&["--show-output"])?;
        println!("{result}");
        let failures = doc_results(&names, &result)?;
        if status.success() != failures.is_empty()
            || (!status.success() && status.code() != Some(101))
        {
            return Err(format!("unexpected rustdoc status: {status}").into());
        }
        for name in failures {
            // rustdoc splits --test-args on whitespace. Pick a word
            // unique to this example and verify the returned ID again.
            let filter = name
                .split_whitespace()
                .find(|word| {
                    !word.starts_with('-')
                        && names
                            .iter()
                            .filter(|candidate| candidate.contains(word))
                            .count()
                            == 1
                })
                .ok_or_else(|| format!("ambiguous rustdoc name: {name}"))?;
            let (status, retry) = command(&["--show-output", filter])?;
            println!("{retry}");
            if !status.success() || !doc_results(&[name], &retry)?.is_empty() {
                return Err(format!("rustdoc failed twice: {name}").into());
            }
            println!("FLAKY rustdoc {name} (first failure above)");
        }
    }
    Ok(())
}

fn doc_results<'a>(names: &[&str], result: &'a str) -> Result<Vec<&'a str>> {
    let mut seen = Vec::new();
    let mut failures = Vec::new();
    for line in result.lines() {
        if skip(line) {
            return Err("rustdoc skip".into());
        }
        if let Some((name, outcome @ ("ok" | "FAILED"))) = line
            .strip_prefix("test ")
            .and_then(|t| t.rsplit_once(" ... "))
        {
            let name = name.strip_suffix(" - compile fail").unwrap_or(name);
            seen.push(name);
            if outcome == "FAILED" {
                failures.push(name);
            }
        }
    }
    seen.sort_unstable();
    if names != seen || seen.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("missing or duplicate rustdoc examples".into());
    }
    Ok(failures)
}

fn skip(line: &str) -> bool {
    let line = line.trim();
    let mut words = line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    words.any(|w| matches!(w, "SKIP" | "SKIPPED" | "SKIPPING"))
        || line.contains("NOT RUN")
        || line.contains("(not run)")
        || line.starts_with("skipping ")
        || line.ends_with("skipping")
        || line.contains("skipped:")
        || line.ends_with(" skipped")
        || line.contains(" skipped /")
}

// A few probes deliberately print a skip from the command under test.
// Match the diagnostic as well as the test, so a real early exit still counts.
fn diagnostic(id: &Id, line: &str) -> bool {
    match (id.0.as_str(), id.1.as_str()) {
        (
            "wefton",
            "n01_commands::setup_real::tests::real_iso_setup_answers_never_use_os_user_as_actor"
            | "n01_commands::setup_real::tests::real_iso_setup_real_fresh_runs_sandbox_on_fake_backend",
        ) => {
            let json = line
                .strip_prefix("default-actor child summary: ")
                .or_else(|| line.strip_prefix("setup summary on the fake backend: "))
                .unwrap_or(line);
            json.starts_with('{')
                && serde_json::from_str::<serde_json::Value>(json)
                    .is_ok_and(|v| v["canary"]["skipped"] == false && v["steps"].is_array())
        }
        ("wefton-cli::it", "text_table_acceptance::text_table_covers_the_sources") => {
            (line.starts_with("entry not used: \"") && line.ends_with('"'))
                || (line.starts_with("no Chinese for \"")
                    && line.ends_with("); add it to assets/locales/text"))
        }
        (
            "wefton-isolation-backends",
            "bwrap_launch::tests::stale_helper_is_explicitly_skipped",
        ) => {
            line.starts_with("SKIP bubblewrap launch: ")
                && line.contains("wefton-stale-helper-")
                && line.contains(" is an incompatible helper;")
        }
        ("wefton::it", "winlift_route::full_status") => {
            line == "WINLIFT_GATE winlift_route/full_status SKIPPED setup probe is Windows-only"
        }
        ("wefton::it", "winlift_route::paths_and_job") => matches!(
            line,
            "WINLIFT_NOTE job trace is Windows-only; positive control skipped"
                | "WINLIFT_GATE winlift_route/paths_and_job SKIPPED job positive control is Windows-only; cross-volume check is Windows-only"
        ),
        (
            "xtask::bin/xtask",
            "release_features::tests::check_release_features_probes_named_binaries",
        ) => line.starts_with("STEP check-release-features SKIP engine binary ("),
        _ => false,
    }
}

#[derive(Deserialize)]
struct Report {
    #[serde(rename = "@tests")]
    tests: usize,
    testsuite: Vec<Suite>,
}
#[derive(Deserialize)]
struct Suite {
    #[serde(rename = "@name")]
    name: String,
    testcase: Vec<Case>,
}
#[derive(Deserialize)]
struct Case {
    #[serde(rename = "@name")]
    name: String,
    #[serde(rename = "system-out")]
    out: String,
    #[serde(rename = "system-err")]
    err: String,
    #[serde(alias = "error")]
    failure: Option<Failure>,
    skipped: Option<()>,
    #[serde(rename = "flakyFailure", alias = "flakyError")]
    flaky: Option<Attempt>,
    #[serde(rename = "rerunFailure", alias = "rerunError")]
    rerun: Option<()>,
}

#[derive(Deserialize)]
struct Failure {
    #[serde(rename = "@message", default)]
    message: String,
    #[serde(rename = "@type", default)]
    kind: String,
}

#[derive(Deserialize)]
struct Attempt {
    #[serde(rename = "@message", default)]
    message: String,
    #[serde(rename = "system-out")]
    out: String,
    #[serde(rename = "system-err")]
    err: String,
}

fn known(text: &str) -> Result<BTreeMap<Id, &str>> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let (Some(binary), Some(name), Some(reason), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(format!("invalid skip row: {line}").into());
        };
        if reason.trim().is_empty() || map.insert((binary.into(), name.into()), reason).is_some() {
            return Err(format!("empty reason or duplicate: {line}").into());
        }
    }
    Ok(map)
}

type Failures = BTreeMap<Id, String>;

fn audit(
    path: &Path,
    mut left: Tests,
    allowed: &str,
    mut log: impl Write,
    mut missing: impl Write,
    previous: &Failures,
) -> Result<Failures> {
    let mut failures = Failures::new();
    let xml = bounded(File::open(path)?, 256 << 20)?;
    if !xml.trim_end().ends_with("</testsuites>") {
        return Err("cut JUnit result".into());
    }
    let report: Report = quick_xml::de::from_str(&xml)?;
    let allowed = known(allowed)?;
    let mut bad = report.tests != left.len() || left.is_empty();
    for suite in report.testsuite {
        for case in suite.testcase {
            let id = (suite.name.clone(), case.name);
            let (binary, test) = &id;
            if !left.remove(&id) {
                return Err(format!("unexpected result {id:?}").into());
            }
            // A nested attempt belongs to this ID, never to another
            // selected test. A failed rerun has exhausted the budget.
            let prior = previous.get(&id);
            if case.skipped.is_some()
                || case.rerun.is_some()
                || (case.flaky.is_some() && (case.failure.is_some() || prior.is_some()))
            {
                bad = true;
                continue;
            }
            let reason = case
                .out
                .lines()
                .chain(case.err.lines())
                .chain(
                    case.flaky
                        .iter()
                        .flat_map(|a| a.out.lines().chain(a.err.lines())),
                )
                .find(|line| skip(line) && !diagnostic(&id, line.trim()));
            if let Some(failure) = case.failure {
                if reason.is_none() && prior.is_none() {
                    failures.insert(
                        id,
                        format!(
                            "{} {}\n{}\n{}",
                            failure.kind, failure.message, case.out, case.err
                        ),
                    );
                    continue;
                }
                bad = true;
                if reason.is_none() {
                    continue;
                }
            }
            if reason.is_some() {
                bad |= prior.is_some() || case.flaky.is_some();
            } else if let Some(first) = prior {
                writeln!(log, "FLAKY {binary} {test} first failure: {first}")?;
            } else if let Some(first) = &case.flaky {
                writeln!(
                    log,
                    "FLAKY {binary} {test} first failure: {}\n{}\n{}",
                    first.message, first.out, first.err
                )?;
            }
            match (reason, allowed.get(&id)) {
                (Some(line), None) => {
                    bad = true;
                    writeln!(log, "UNLISTED SKIP {binary} {test}: {line}")?;
                    let reason: String = line
                        .trim()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(180)
                        .collect();
                    writeln!(missing, "{binary}\t{test}\t{reason}")?;
                }
                (Some(line), Some(why)) => {
                    writeln!(log, "NOT RUN {binary} {test} ({why}): {line}")?
                }
                (None, Some(why)) => writeln!(log, "RAN {binary} {test} (listed for {why})")?,
                _ => (),
            }
        }
    }
    complete(&left)?;
    if bad {
        return Err("failed, incomplete or unlisted test results".into());
    }
    Ok(failures)
}

fn execute(name: &str, missing: Option<&str>) -> Result<()> {
    if !sets().iter().any(|s| s == name) {
        return Err(format!("unknown set {name}").into());
    }
    let pdf = if name == "pdf-only" {
        &list(&scope(PDF, "all"))? - &list(&scope(BASE, "all"))?
    } else {
        Tests::new()
    };
    let args = arguments(name, &pdf)?;
    let expected = list(&args)?;
    if expected.is_empty() {
        return Err(format!("empty set: {name}").into());
    }
    let mut rows = Vec::new();
    let result = run_set(name, args, expected, &mut rows);
    if let Some(file) = missing {
        let mut tmp =
            tempfile::NamedTempFile::new_in(Path::new(file).parent().unwrap_or(Path::new(".")))?;
        tmp.write_all(&rows)?;
        tmp.persist_noclobber(file)?;
    }
    result?;
    if name == "doctests" {
        docs(true)?;
    }
    Ok(())
}

fn run_set(name: &str, args: Vec<String>, expected: Tests, rows: &mut Vec<u8>) -> Result<()> {
    let failures = batch(name, args, expected, &Failures::new(), rows)?;
    if !failures.is_empty() {
        // Retry only complete, failed cases. Run them one at a time
        // after the parallel set has drained, retaining its feature set.
        let retry: Tests = failures.keys().cloned().collect();
        let features = if name == "pdf-only" { PDF } else { BASE };
        let mut args = selection(features, "all", &exact(&retry)?);
        args.extend(["-P".into(), profile(name).into()]);
        batch(name, args, retry, &failures, rows)?;
    }
    Ok(())
}

fn batch(
    name: &str,
    args: Vec<String>,
    expected: Tests,
    previous: &Failures,
    rows: &mut Vec<u8>,
) -> Result<Failures> {
    // A fresh private directory prevents stale or simultaneous reports from counting.
    #[cfg(unix)]
    let dir = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()?;
    #[cfg(not(unix))]
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("results.xml");
    let config = dir.path().join("report.toml");
    let profile = profile(name);
    let path_literal = serde_json::to_string(&path)?;
    fs::write(
        &config,
        format!("[profile.{profile}.junit]\npath = {path_literal}\nstore-success-output = true\n"),
    )?;
    let threads = if name == "doctests" || !previous.is_empty() {
        "1"
    } else {
        "4"
    };
    let mut cmd = Command::new("cargo");
    cmd.args(["nextest", "run", "--tool-config-file"])
        .arg(format!("wefton:{}", config.display()));
    cmd.args(["--no-fail-fast", "--retries", "0"])
        .args(["--test-threads", threads]);
    let (status, output) = cargo(cmd.args(args))?;
    print!("{output}");
    let failures = audit(&path, expected, SKIPS, std::io::stdout(), rows, previous)?;
    // Only nextest's test-failure exit can be recovered by a retry.
    if !(status.success() && failures.is_empty()
        || status.code() == Some(100) && !failures.is_empty())
    {
        return Err(format!("nextest run failed: {status}").into());
    }
    Ok(failures)
}

pub fn run(args: &[String]) -> i32 {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["--list"] => {
            for name in sets() {
                println!("{name}");
            }
            for (filter, reason) in GATE.iter().chain(REALISO_EXCLUDED).chain(MANUAL) {
                println!("NOT RUN {filter}: {reason}");
            }
            return 0;
        }
        ["--list-json"] | ["--list-json", "--github-output"] => {
            let prefix = if args.len() == 2 { "sets=" } else { "" };
            println!("{prefix}{}", serde_json::json!(sets()));
            return 0;
        }
        ["parity"] => parity(),
        ["run", name] => execute(name, None),
        ["run", name, "--write-missing", file] => execute(name, Some(file)),
        _ => {
            eprintln!(
                "ci-tests: expected --list, --list-json [--github-output], parity or run SET [--write-missing FILE]"
            );
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ci-tests: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<testsuites tests="1"><testsuite name="bin"><testcase name="case"><system-out/><system-err/></testcase></testsuite></testsuites>"#;

    fn one() -> Tests {
        [("bin".into(), "case".into())].into()
    }

    #[test]
    fn parity_rejects_overlap_omission_and_empty_sets() {
        let mut left = one();
        assert!(complete(&left).is_err());
        assert!(claim(&mut left, "empty", Tests::new()).is_err());
        claim(&mut left, "one", one()).unwrap();
        assert!(complete(&left).is_ok());
        assert!(claim(&mut left, "two", one()).is_err());
        assert!(selected(r#"{"rust-suites":{"bin":{"status":"skipped"}}}"#, true).is_err());
    }

    #[test]
    fn missing_cut_or_unrecorded_output_is_red() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("result.xml");
        let check = || audit(&file, one(), "", Vec::new(), Vec::new(), &Failures::new());
        assert!(check().is_err());
        let xml = XML;
        fs::write(&file, xml).unwrap();
        check().unwrap();
        for bad in [
            xml.replace("</testsuites>", ""),
            xml.replace("<system-out/>", ""),
        ] {
            fs::write(&file, bad).unwrap();
            assert!(check().is_err());
        }
    }

    #[test]
    fn nested_attempts_keep_one_id_and_cannot_hide_skips() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("result.xml");
        let prior = r#"<flakyFailure message="first failure"><system-out/><system-err>panic evidence</system-err></flakyFailure>"#;
        let xml = XML.replace("</testcase>", &format!("{prior}</testcase>"));
        let mut log = Vec::new();
        fs::write(&file, &xml).unwrap();
        let failed = audit(&file, one(), "", &mut log, Vec::new(), &Failures::new()).unwrap();
        assert!(failed.is_empty());
        let log = String::from_utf8(log).unwrap();
        assert!(log.contains("FLAKY bin case") && log.contains("panic evidence"));
        for bad in [
            xml.replace("panic evidence", "SKIP: missing"),
            xml.replace(prior, &prior.repeat(2)),
            xml.replace(prior, "<rerunFailure/>"),
            xml.replace(prior, "<skipped/>"),
            xml.replace(prior, "<failure/><rerunError/>"),
            xml.replace("<system-out/>", "<system-out>SKIP</system-out>"),
        ] {
            fs::write(&file, bad).unwrap();
            let mut log = Vec::new();
            assert!(
                audit(
                    &file,
                    one(),
                    "bin\tcase\tlisted",
                    &mut log,
                    Vec::new(),
                    &Failures::new()
                )
                .is_err()
            );
            assert!(!String::from_utf8(log).unwrap().contains("FLAKY"));
        }
    }

    #[test]
    fn a_retry_only_passes_a_clean_second_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("result.xml");
        let prior: Failures = [(("bin".into(), "case".into()), "kind first".into())].into();
        fs::write(&file, XML).unwrap();
        let mut log = Vec::new();
        let failed = audit(&file, one(), "", &mut log, Vec::new(), &prior).unwrap();
        assert!(failed.is_empty());
        assert!(String::from_utf8(log).unwrap().contains("FLAKY bin case"));
        // A second failure, a skip on retry, or a nested attempt with a
        // recorded first failure can never turn green, listed or not.
        for bad in [
            XML.replace("</testcase>", "<failure message=\"again\"/></testcase>"),
            XML.replace("<system-err/>", "<system-err>SKIP: gone</system-err>"),
            XML.replace(
                "</testcase>",
                "<flakyFailure message=\"first\"><system-out/><system-err/></flakyFailure></testcase>",
            ),
        ] {
            fs::write(&file, bad).unwrap();
            let mut log = Vec::new();
            assert!(
                audit(&file, one(), "bin\tcase\tlisted", &mut log, Vec::new(), &prior).is_err()
            );
            assert!(!String::from_utf8(log).unwrap().contains("FLAKY"));
        }
    }

    #[test]
    fn distinguish_probe_output_from_a_test_exit() {
        for (binary, name, line) in [
            (
                "wefton",
                "n01_commands::setup_real::tests::real_iso_setup_answers_never_use_os_user_as_actor",
                r#"default-actor child summary: {"canary":{"skipped":false},"steps":[{"detail":"skipped: no_project"}]}"#,
            ),
            (
                "wefton",
                "n01_commands::setup_real::tests::real_iso_setup_real_fresh_runs_sandbox_on_fake_backend",
                r#"{"canary":{"skipped":false},"steps":[{"detail":"skipped: no_project"}]}"#,
            ),
            (
                "wefton-cli::it",
                "text_table_acceptance::text_table_covers_the_sources",
                r#"entry not used: "{step} skipped: human actor required""#,
            ),
            (
                "wefton-cli::it",
                "text_table_acceptance::text_table_covers_the_sources",
                r#"no Chinese for "SKIP: no Git" (crates/process/src/host_git/arguments.rs:618, reason -); add it to assets/locales/text"#,
            ),
            (
                "wefton-isolation-backends",
                "bwrap_launch::tests::stale_helper_is_explicitly_skipped",
                "SKIP bubblewrap launch: /tmp/wefton-stale-helper-1 is an incompatible helper; build wefton",
            ),
            (
                "wefton::it",
                "winlift_route::full_status",
                "WINLIFT_GATE winlift_route/full_status SKIPPED setup probe is Windows-only",
            ),
            (
                "wefton::it",
                "winlift_route::paths_and_job",
                "WINLIFT_NOTE job trace is Windows-only; positive control skipped",
            ),
            (
                "wefton::it",
                "winlift_route::paths_and_job",
                "WINLIFT_GATE winlift_route/paths_and_job SKIPPED job positive control is Windows-only; cross-volume check is Windows-only",
            ),
            (
                "xtask::bin/xtask",
                "release_features::tests::check_release_features_probes_named_binaries",
                "STEP check-release-features SKIP engine binary (the packaging checks the shipped program with --engine-bin)",
            ),
        ] {
            let id = (binary.to_string(), name.to_string());
            assert!(skip(line) && diagnostic(&id, line));
            assert!(!diagnostic(&id, "SKIP: prerequisite missing"));
            assert!(!diagnostic(&("other".into(), name.into()), line));
        }
    }

    #[test]
    fn only_listed_skips_pass_and_both_outcomes_are_news() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("result.xml");
        let mut rows = Vec::new();
        let mut log = Vec::new();
        for mark in [
            "SKIPPED: unavailable",
            "SANDBOX-SKIP test",
            "NOT RUN test",
            "skipping real bubblewrap",
            "KEYRING-SKIP test",
        ] {
            assert!(skip(mark));
        }
        let xml = XML.replace(
            "<system-err/>",
            "<system-err>SKIPPED: unavailable</system-err>",
        );
        fs::write(&file, &xml).unwrap();
        assert!(audit(&file, one(), "", &mut log, &mut rows, &Failures::new()).is_err());
        let allowed = String::from_utf8(rows).unwrap();
        assert_eq!(allowed, "bin\tcase\tSKIPPED: unavailable\n");
        audit(
            &file,
            one(),
            &allowed,
            &mut log,
            Vec::new(),
            &Failures::new(),
        )
        .unwrap();
        fs::write(&file, xml.replace("SKIPPED: unavailable", "ok")).unwrap();
        audit(
            &file,
            one(),
            &allowed,
            &mut log,
            Vec::new(),
            &Failures::new(),
        )
        .unwrap();
        let text = String::from_utf8(log).unwrap();
        assert!(text.contains("NOT RUN bin case") && text.contains("RAN bin case"));
    }
}

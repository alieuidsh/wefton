// Product hints must name commands that exist, and the `agent`
// missing-subcommand error must list every subcommand `--help` lists.
// The command table is, by turns, read from the command catalog in
// crates/feature-ports (the table behind `--help`) and from the real
// binary's `--help` output -- never hardcoded, so the checks drift with the
// installed registry.

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::process::Output;

#[cfg(target_os = "linux")]
fn run(dir: &std::path::Path, args: &[&str], lang: &str) -> Output {
    crate::harness::ext::wefton_command()
        .env("WEFTON_LANG", lang)
        .env("WEFTON_ACTOR", "human:d41")
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .output()
        .unwrap()
}

/// Subcommands of `group`, parsed from `wefton <group> --help` lines such as
/// `agent ask [options]`. This is the installed command table as a user sees
/// it. (On Windows a group without a native handler prints the top-level
/// listing instead; its lines still start with the group word, so the same
/// parse works.)
#[cfg(target_os = "linux")]
fn help_subcommands(dir: &std::path::Path, group: &str) -> Vec<String> {
    let output = run(dir, &[group, "--help"], "en");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut subs: Vec<String> = Vec::new();
    for line in stdout.lines() {
        let mut words = line.split_whitespace();
        if words.next() == Some(group)
            && let Some(sub) = words.next()
            && sub.starts_with(|c: char| c.is_ascii_alphabetic())
            && !sub.starts_with('[')
            && !subs.iter().any(|known| known == sub)
        {
            subs.push(sub.to_owned());
        }
    }
    assert!(
        !subs.is_empty(),
        "{group} --help listed no subcommands; stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    subs
}

/// Every `wefton <group> <sub>` hint appearing in a product source file.
fn hinted_commands(source: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (index, _) in source.match_indices("wefton ") {
        let rest = &source[index + "wefton ".len()..];
        let mut words = rest.split_whitespace();
        let (Some(group), Some(sub)) = (words.next(), words.next()) else {
            continue;
        };
        let clean = |word: &str| {
            word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .to_owned()
        };
        let pair = (clean(group), clean(sub));
        if !pair.0.is_empty() && !pair.1.is_empty() && !pairs.contains(&pair) {
            pairs.push(pair);
        }
    }
    pairs
}

/// The installed command table from the command catalog: platform-independent, unlike the
/// Windows help listing, which omits some groups.
fn bound_route_table() -> BTreeMap<String, Vec<String>> {
    let table: BTreeMap<String, Vec<String>> =
        wefton_feature_ports::commands::catalog::bound_groups()
            .into_iter()
            .map(|spec| {
                let words = spec.words.iter().filter(|word| !word.is_empty());
                (
                    spec.group.to_owned(),
                    words.map(|word| (*word).to_owned()).collect(),
                )
            })
            .collect();
    assert!(
        table.contains_key("agent") && table.contains_key("runner"),
        "the catalog has no agent/runner groups: {:?}",
        table.keys().collect::<Vec<_>>()
    );
    table
}

#[test]
fn failure_notice_hints_name_existing_commands() {
    // The failure-notice product sources: the terminal-notice builder inputs
    // and the notice builder itself (its quota hint names `message retry`).
    let sources: [(&str, &str); 2] = [
        (
            "terminal_notice.rs",
            include_str!("../../../sessions/src/session_command/terminal_notice.rs"),
        ),
        (
            "notice_builder.rs",
            include_str!("../../../sessions/src/notice_builder.rs"),
        ),
    ];
    let table = bound_route_table();
    let mut checked: Vec<String> = Vec::new();
    for (name, source) in &sources {
        for (group, sub) in hinted_commands(source) {
            let subs = table.get(&group).map_or_else(Vec::new, Vec::clone);
            if table.contains_key(&group) && subs.is_empty() {
                continue; // a command of one word, such as `wefton guide`
            }
            assert!(
                subs.iter().any(|known| known == &sub),
                "{name} hints `wefton {group} {sub}` but the command table lists                  `{group}` subcommands only: {}",
                subs.join(", ")
            );
            checked.push(format!("{group} {sub}"));
        }
    }
    // Non-vacuous: the scan must have found the inspect hint at all.
    assert!(
        checked.iter().any(|hint| hint == "runner status"),
        "inspect hint must be checked against the runner table, checked: {checked:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn agent_missing_subcommand_lists_every_help_subcommand() {
    // The linux `agent` handler (n01_commands::imp::agent) owns this error;
    // on Windows the same argv routes to the linux-only refusal instead.
    let dir = tempfile::tempdir().unwrap();
    let expected = help_subcommands(dir.path(), "agent");
    for lang in ["en", "zh-TW"] {
        for args in [&["agent"][..], &["agent", "bogus"][..]] {
            let output = run(dir.path(), args, lang);
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert_ne!(
                output.status.code(),
                Some(0),
                "missing/unknown agent subcommand must fail ({lang}, {args:?}): {stderr}"
            );
            for sub in &expected {
                assert!(
                    stderr.contains(sub.as_str()),
                    "{lang} {args:?} error must list {sub} (from --help: {expected:?}); got: {stderr}"
                );
            }
        }
    }
    let zh = run(dir.path(), &["agent"], "zh-TW");
    let stderr = String::from_utf8_lossy(&zh.stderr).into_owned();
    assert!(
        stderr.contains("需要"),
        "zh-TW error must carry the Traditional Chinese wording, got: {stderr}"
    );
}

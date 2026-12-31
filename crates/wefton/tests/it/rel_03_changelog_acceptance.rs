//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::time::Duration;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn read_workspace(relative: &str) -> String {
    let path = workspace_root().join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn released_version(changelog: &str) -> String {
    changelog
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("## [")?;
            let (version, _) = rest.split_once(']')?;
            (version != "Unreleased").then(|| version.to_owned())
        })
        .next()
        .expect("CHANGELOG.md has no released version heading")
}

#[test]
fn acceptance_released_version_matches_wefton_version_output() {
    let changelog = read_workspace("CHANGELOG.md");
    let released = released_version(&changelog);
    assert_eq!(
        released,
        env!("CARGO_PKG_VERSION"),
        "top released CHANGELOG heading must equal the wefton crate version"
    );
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["--version"])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")));
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("execute wefton --version: {error}"));
    assert_eq!(
        output.status.code(),
        Some(0),
        "wefton --version failed: {}",
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with(released.as_str()),
        "wefton --version output {stdout:?} does not start with the released version {released}",
    );
}

#[test]
fn acceptance_sections_suffixes_and_readme_links() {
    let changelog = read_workspace("CHANGELOG.md");
    assert!(changelog.contains("## EN"), "missing EN section");
    assert!(changelog.contains("## zh-TW"), "missing zh-TW section");
    for line in changelog.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("## [") {
            let (version, after) = rest.split_once(']').expect("malformed heading");
            let suffix = after.trim().strip_prefix('-').map(str::trim).unwrap_or("");
            assert!(
                version == "Unreleased"
                    || suffix == "Unreleased"
                    || (suffix.len() == 10
                        && suffix.as_bytes()[4] == b'-'
                        && suffix.as_bytes()[7] == b'-'
                        && suffix.chars().filter(|c| *c == '-').count() == 2
                        && suffix[..4].chars().all(|c| c.is_ascii_digit())
                        && suffix[5..7].chars().all(|c| c.is_ascii_digit())
                        && suffix[8..].chars().all(|c| c.is_ascii_digit())),
                "release heading must end with Unreleased or a past ISO date: {trimmed}"
            );
        }
    }
    for name in ["README.md", "README.zh-TW.md"] {
        let text = read_workspace(name);
        assert!(
            text.lines()
                .any(|line| line.trim_start().starts_with('-') && line.contains("CHANGELOG.md")),
            "{name} Documentation list does not link CHANGELOG.md"
        );
        assert!(
            !text.contains("2026-12-01"),
            "{name} still asserts the old first-release date"
        );
    }
}

#[test]
fn acceptance_added_runtimes_are_supported() {
    let changelog = read_workspace("CHANGELOG.md");
    let readme = read_workspace("README.md");
    let supported_start = readme
        .find("## Supported coding CLIs")
        .expect("Supported coding CLIs section missing");
    let supported_end = readme[supported_start + 1..]
        .find("\n## ")
        .map(|index| supported_start + 1 + index)
        .unwrap_or(readme.len());
    let supported = &readme[supported_start..supported_end];
    let mut spans = Vec::new();
    let mut in_added = false;
    for line in changelog.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("### ") {
            in_added = trimmed == "### Added" || trimmed == "### 新增";
            continue;
        }
        if trimmed.starts_with("## ") {
            in_added = false;
            continue;
        }
        if in_added && trimmed.starts_with("- ") {
            let mut rest = trimmed;
            while let Some(start) = rest.find('`') {
                let after = &rest[start + 1..];
                if let Some(end) = after.find('`') {
                    spans.push(after[..end].to_owned());
                    rest = &after[end + 1..];
                } else {
                    break;
                }
            }
        }
    }
    assert!(!spans.is_empty(), "no runtime ids under the Added lists");
    for span in &spans {
        assert!(
            supported.contains(span.as_str()),
            "Added runtime id {span} is not in README.md Supported coding CLIs"
        );
    }
}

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

fn section_text<'a>(document: &'a str, heading: &str) -> &'a str {
    let start = document
        .find(heading)
        .unwrap_or_else(|| panic!("section {heading} missing"));
    let rest = &document[start + heading.len()..];
    let end = rest
        .find("\n## ")
        .map(|index| start + heading.len() + index);
    match end {
        Some(end) => &document[start..end],
        None => &document[start..],
    }
}

fn changelog_language_sections(document: &str) -> (&str, &str) {
    let english_start = document.find("## EN").expect("section ## EN missing");
    let after_english = &document[english_start..];
    let chinese_offset = after_english
        .find("## zh-TW")
        .expect("section ## zh-TW missing");
    let chinese_start = english_start + chinese_offset;
    (
        &document[english_start..chinese_start],
        &document[chinese_start..],
    )
}

fn version_headings(section: &str) -> Vec<String> {
    section
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("## [").and_then(|rest| {
                rest.split_once(']')
                    .map(|(version, _)| version.to_owned())
                    .or_else(|| rest.strip_suffix(']').map(str::to_owned))
            })
        })
        .collect()
}

fn release_heading_suffix(line: &str) -> Option<Option<&str>> {
    let rest = line.strip_prefix("## [")?;
    let (_, after) = rest.split_once(']')?;
    let after = after.trim();
    if after.is_empty() {
        return Some(None);
    }
    Some(Some(
        after.strip_prefix('-').map(str::trim).unwrap_or(after),
    ))
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

fn assert_release_suffix(version: &str, suffix: Option<Option<&str>>, line: &str) {
    let Some(suffix) = suffix.flatten() else {
        assert!(
            version == "Unreleased",
            "release heading {line} must carry `Unreleased` or an ISO date through today"
        );
        return;
    };
    if suffix == "Unreleased" {
        return;
    }
    let bytes = suffix.as_bytes();
    let shape = suffix.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && suffix[..4].chars().all(|c| c.is_ascii_digit())
        && suffix[5..7].chars().all(|c| c.is_ascii_digit())
        && suffix[8..10].chars().all(|c| c.is_ascii_digit());
    assert!(
        shape,
        "release heading must end with `Unreleased` or an ISO date through today (YYYY-MM-DD): {line}"
    );
    let year: i64 = suffix[..4].parse().unwrap();
    let month: i64 = suffix[5..7].parse().unwrap();
    let day: i64 = suffix[8..10].parse().unwrap();
    assert!(
        (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month),
        "release heading carries an invalid calendar date: {line}"
    );
    assert!(
        days_from_civil(year, month, day) <= today_days(),
        "release heading carries a date that is in the future: {line}"
    );
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted = if month <= 2 { year - 1 } else { year };
    let era = adjusted.div_euclid(400);
    let year_of_era = adjusted.rem_euclid(400);
    let month_index = month + 12 * u64::from(month <= 2) as i64 - 3;
    let day_of_year = (153 * month_index + 2).div_euclid(5) + day - 1;
    let day_of_era =
        year_of_era * 365 + year_of_era.div_euclid(4) - year_of_era.div_euclid(100) + day_of_year;
    era * 146097 + day_of_era - 719468
}

fn today_days() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time before epoch");
    // Release dates follow the Taipei calendar (UTC+8).
    ((now.as_secs() + 8 * 3600) / 86_400) as i64
}

fn added_code_spans(section: &str, added_headings: &[&str]) -> Vec<String> {
    let mut spans = Vec::new();
    let mut in_added = false;
    for line in section.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("### ") {
            in_added = added_headings.contains(&trimmed);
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
    spans
}

fn supported_runtime_list(readme: &str) -> String {
    section_text(readme, "## Supported coding CLIs").to_owned()
}

#[test]
fn changelog_top_release_matches_executable_version() {
    let changelog = read_workspace("CHANGELOG.md");
    let released: Vec<String> = version_headings(&changelog)
        .into_iter()
        .filter(|heading| heading != "Unreleased")
        .collect();
    assert!(
        !released.is_empty(),
        "CHANGELOG.md has no released version heading"
    );
    assert_eq!(
        released[0],
        env!("CARGO_PKG_VERSION"),
        "top released CHANGELOG heading must equal the wefton crate version"
    );
}

#[test]
fn changelog_sections_headings_and_dates() {
    let changelog = read_workspace("CHANGELOG.md");
    assert!(
        changelog.contains("## EN"),
        "CHANGELOG.md is missing the EN language section"
    );
    assert!(
        changelog.contains("## zh-TW"),
        "CHANGELOG.md is missing the zh-TW language section"
    );
    let (english, chinese) = changelog_language_sections(&changelog);
    let english_headings = version_headings(english);
    let chinese_headings = version_headings(chinese);
    assert!(
        !english_headings.is_empty(),
        "EN section has no version headings"
    );
    assert_eq!(
        english_headings, chinese_headings,
        "EN and zh-TW sections must carry the same version headings"
    );
    for section in [english, chinese] {
        for line in section.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with('#') {
                continue;
            }
            let mut rest = trimmed;
            while let Some(index) = rest.find(|c: char| c.is_ascii_digit()) {
                let candidate = &rest[index..];
                if candidate.len() >= 10
                    && let Some(date) = candidate.get(..10)
                    && date.as_bytes()[4] == b'-'
                    && date.as_bytes()[7] == b'-'
                    && date[..4].chars().all(|c| c.is_ascii_digit())
                    && date[5..7].chars().all(|c| c.is_ascii_digit())
                    && date[8..10].chars().all(|c| c.is_ascii_digit())
                {
                    let year: i64 = date[..4].parse().unwrap();
                    let month: i64 = date[5..7].parse().unwrap();
                    let day: i64 = date[8..10].parse().unwrap();
                    assert!(
                        days_from_civil(year, month, day) <= today_days(),
                        "heading carries a date that is in the future: {trimmed}"
                    );
                    rest = &candidate[10..];
                } else {
                    rest = &candidate[1..];
                }
            }
        }
    }
}

#[test]
fn changelog_release_suffixes_are_unreleased_or_past() {
    let changelog = read_workspace("CHANGELOG.md");
    let (english, chinese) = changelog_language_sections(&changelog);
    for section in [english, chinese] {
        let mut checked = 0;
        for line in section.lines() {
            let trimmed = line.trim();
            let Some(version) = trimmed
                .strip_prefix("## [")
                .and_then(|rest| rest.split_once(']').map(|(version, _)| version))
            else {
                continue;
            };
            assert_release_suffix(version, release_heading_suffix(trimmed), trimmed);
            checked += 1;
        }
        assert!(checked > 0, "section has no release headings to validate");
    }
}

#[test]
fn changelog_added_runtimes_are_supported() {
    let changelog = read_workspace("CHANGELOG.md");
    let readme = read_workspace("README.md");
    let supported = supported_runtime_list(&readme);
    let (english, chinese) = changelog_language_sections(&changelog);
    let mut spans = added_code_spans(english, &["### Added"]);
    spans.extend(added_code_spans(chinese, &["### 新增"]));
    assert!(
        !spans.is_empty(),
        "no runtime ids found under the Added lists"
    );
    for span in &spans {
        assert!(
            supported.contains(span.as_str()),
            "Added runtime id {span} is not in README.md's Supported coding CLIs list"
        );
    }
}

#[test]
fn readmes_link_changelog_and_drop_first_released() {
    for (readme, heading) in [
        ("README.md", "## Documentation"),
        ("README.zh-TW.md", "## 文件"),
    ] {
        let text = read_workspace(readme);
        let documentation = section_text(&text, heading);
        assert!(
            documentation
                .lines()
                .any(|line| line.trim_start().starts_with('-') && line.contains("CHANGELOG.md")),
            "{readme} Documentation list does not link CHANGELOG.md"
        );
    }
    let english = read_workspace("README.md");
    assert!(
        !english.contains("First released 2026-12-01"),
        "README.md still asserts the old first-release date"
    );
    let chinese = read_workspace("README.zh-TW.md");
    assert!(
        !chinese.contains("2026-12-01"),
        "README.zh-TW.md still asserts the old first-release date"
    );
}

#[test]
fn released_version_matches_wefton_version_output() {
    let changelog = read_workspace("CHANGELOG.md");
    let released: Vec<String> = version_headings(&changelog)
        .into_iter()
        .filter(|heading| heading != "Unreleased")
        .collect();
    assert!(
        !released.is_empty(),
        "CHANGELOG.md has no released version heading"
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
        stdout.starts_with(released[0].as_str()),
        "wefton --version output {stdout:?} does not start with the released version {}",
        released[0],
    );
}

#[test]
fn december_release_precedes_new_year_by_one_day() {
    assert_eq!(
        days_from_civil(2026, 12, 31) + 1,
        days_from_civil(2027, 1, 1)
    );
}

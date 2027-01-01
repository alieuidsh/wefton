use super::*;

pub fn check(root: &Path, notice: Option<&Path>, out: &mut dyn Write) -> i32 {
    let expected = match expected_entries(root) {
        Ok(entries) => entries,
        Err(failure) => {
            emit(out, &[failure]);
            let _ = writeln!(out, "check-notice: FAIL metadata");
            return 1;
        }
    };
    let path = notice
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(NOTICE_FILE));
    let text = match read_capped(&path, NOTICE_MAX_BYTES) {
        Ok(text) => text,
        Err(error) => {
            emit(
                out,
                &[problem(
                    "notice_unreadable",
                    format!("cannot read {}: {error}", path.display()),
                    format!("無法讀取 {}：{error}", path.display()),
                )],
            );
            let _ = writeln!(out, "check-notice: FAIL unreadable");
            return 1;
        }
    };
    let parsed = match parse_notice(&text) {
        Ok(parsed) => parsed,
        Err(failure) => {
            emit(out, &[failure]);
            let _ = writeln!(out, "check-notice: FAIL format");
            return 1;
        }
    };
    let problems = verify(&expected, &parsed);
    if problems.is_empty() {
        let crates = expected.values().filter(|e| !e.vendored).count();
        let vendored = expected.values().filter(|e| e.vendored).count();
        let _ = writeln!(
            out,
            "check-notice: PASS {crates} crates, {vendored} vendored"
        );
        0
    } else {
        emit(out, &problems);
        let _ = writeln!(out, "check-notice: FAIL {} problems", problems.len());
        1
    }
}

#[derive(Debug)]
struct Parsed {
    name: String,
    version: String,
    license: String,
    line: String,
}

fn parse_notice(text: &str) -> Result<Vec<Parsed>, Problem> {
    let fail = |en: String, zh: String, reason: &'static str| problem(reason, en, zh);
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines
        .iter()
        .position(|l| l.trim_start().starts_with("Third-party components"))
    else {
        return Err(fail(
            "NOTICE has no Third-party components section".to_string(),
            "NOTICE 缺少 Third-party components 區段".to_string(),
            "notice_section_missing",
        ));
    };
    let Some(end) = lines
        .iter()
        .skip(start + 1)
        .position(|l| l.trim_start().starts_with("Development tools"))
        .map(|i| i + start + 1)
    else {
        return Err(fail(
            "NOTICE has no Development tools section".to_string(),
            "NOTICE 缺少 Development tools 區段".to_string(),
            "notice_section_missing",
        ));
    };
    let mut out = Vec::new();
    for (index, raw) in lines.iter().enumerate().take(end).skip(start + 1) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("--- ") {
            continue;
        }
        let Some((name, rest)) = line.split_once(' ') else {
            return Err(fail(
                format!(
                    "NOTICE line {} is not `<name> <version> (<license>)`: {line}",
                    index + 1
                ),
                format!(
                    "NOTICE 第 {} 行格式不符 `<name> <version> (<license>)`：{line}",
                    index + 1
                ),
                "notice_format",
            ));
        };
        let Some((version, tail)) = rest.split_once(" (") else {
            return Err(fail(
                format!(
                    "NOTICE line {} is not `<name> <version> (<license>)`: {line}",
                    index + 1
                ),
                format!(
                    "NOTICE 第 {} 行格式不符 `<name> <version> (<license>)`：{line}",
                    index + 1
                ),
                "notice_format",
            ));
        };
        if name.is_empty() || version.is_empty() || version.contains([' ', ')']) {
            return Err(fail(
                format!(
                    "NOTICE line {} is not `<name> <version> (<license>)`: {line}",
                    index + 1
                ),
                format!(
                    "NOTICE 第 {} 行格式不符 `<name> <version> (<license>)`：{line}",
                    index + 1
                ),
                "notice_format",
            ));
        }
        let license = if let Some((license, _)) = tail.split_once(");") {
            license
        } else if let Some(license) = tail.strip_suffix(')') {
            license
        } else {
            return Err(fail(
                format!(
                    "NOTICE line {} is not `<name> <version> (<license>)`: {line}",
                    index + 1
                ),
                format!(
                    "NOTICE 第 {} 行格式不符 `<name> <version> (<license>)`：{line}",
                    index + 1
                ),
                "notice_format",
            ));
        };
        if license.is_empty() {
            return Err(fail(
                format!("NOTICE line {} names no license: {line}", index + 1),
                format!("NOTICE 第 {} 行未載明授權：{line}", index + 1),
                "notice_format",
            ));
        }
        out.push(Parsed {
            name: name.to_string(),
            version: version.to_string(),
            license: license.to_string(),
            line: line.to_string(),
        });
    }
    Ok(out)
}

fn verify(expected: &BTreeMap<(String, String), Entry>, parsed: &[Parsed]) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut used = BTreeSet::new();
    for ((name, version), entry) in expected {
        let exact = parsed
            .iter()
            .position(|p| p.name == *name && p.version == *version);
        if let Some(index) = exact {
            used.insert(index);
            let found = &parsed[index];
            if found.license != entry.license {
                problems.push(problem(
                    "notice_license_mismatch",
                    format!("NOTICE entry `{name} {version}` says ({}) but the shipped component is ({})", found.license, entry.license),
                    format!("NOTICE 項目 `{name} {version}` 載明 ({})，但出貨元件為 ({})", found.license, entry.license),
                ));
            } else if entry.vendored {
                let missing: Vec<&str> = entry
                    .attribution
                    .iter()
                    .map(String::as_str)
                    .filter(|reference| !found.line.contains(reference))
                    .collect();
                if !missing.is_empty() {
                    problems.push(problem(
                        "notice_attribution_missing",
                        format!(
                            "NOTICE entry `{name} {version}` must reference {}",
                            missing.join(", ")
                        ),
                        format!(
                            "NOTICE 項目 `{name} {version}` 必須引用 {}",
                            missing.join("、")
                        ),
                    ));
                }
            }
            continue;
        }
        let others: Vec<&str> = parsed
            .iter()
            .filter(|p| p.name == *name)
            .map(|p| p.version.as_str())
            .collect();
        if others.is_empty() {
            problems.push(problem(
                "notice_entry_missing",
                format!(
                    "NOTICE lacks third-party entry `{name} {version} ({})`",
                    entry.license
                ),
                format!(
                    "NOTICE 缺少第三方項目 `{name} {version} ({})`",
                    entry.license
                ),
            ));
        } else {
            problems.push(problem(
                "notice_version_mismatch",
                format!(
                    "NOTICE entry `{name}` is version {} but the release ships {version}",
                    others.join(", ")
                ),
                format!(
                    "NOTICE 項目 `{name}` 為版本 {}，但發行版為 {version}",
                    others.join(", ")
                ),
            ));
            for (index, candidate) in parsed.iter().enumerate() {
                if candidate.name == *name {
                    used.insert(index);
                }
            }
        }
    }
    for (index, candidate) in parsed.iter().enumerate() {
        if !used.contains(&index) {
            problems.push(problem(
                "notice_stale_entry",
                format!(
                    "NOTICE entry `{} {}` is not shipped; remove it",
                    candidate.name, candidate.version
                ),
                format!(
                    "NOTICE 項目 `{} {}` 未隨附出貨；請移除",
                    candidate.name, candidate.version
                ),
            ));
        }
    }
    problems
}

pub(super) fn run_write(root: &Path, notice: Option<&Path>) -> i32 {
    let expected = match expected_entries(root) {
        Ok(entries) => entries,
        Err(failure) => {
            emit(&mut std::io::stdout(), &[failure]);
            println!("check-notice: FAIL metadata");
            return 1;
        }
    };
    let path = notice
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(NOTICE_FILE));
    let text = match read_capped(&path, NOTICE_MAX_BYTES) {
        Ok(text) => text,
        Err(error) => {
            emit(
                &mut std::io::stdout(),
                &[problem(
                    "notice_unreadable",
                    format!("cannot read {}: {error}", path.display()),
                    format!("無法讀取 {}：{error}", path.display()),
                )],
            );
            return 1;
        }
    };
    let start = text.lines().position(|l| l == BEGIN_MARKER);
    let end = text.lines().position(|l| l == END_MARKER);
    let (Some(start), Some(end)) = (start, end) else {
        emit(
            &mut std::io::stdout(),
            &[problem(
                "notice_section_missing",
                "NOTICE has no generated crate block; add the marker lines first".to_string(),
                "NOTICE 缺少產生的 crate 區塊；請先加入標記行".to_string(),
            )],
        );
        return 1;
    };
    if end <= start {
        emit(
            &mut std::io::stdout(),
            &[problem(
                "notice_section_missing",
                "NOTICE generated crate markers are out of order".to_string(),
                "NOTICE 產生的 crate 標記順序錯誤".to_string(),
            )],
        );
        return 1;
    }
    let mut generated = String::new();
    let mut count = 0;
    for ((_, _), entry) in expected.iter().filter(|(_, e)| !e.vendored) {
        generated.push_str(&format!(
            "{} {} ({})\n",
            entry.name, entry.version, entry.license
        ));
        count += 1;
    }
    let mut rebuilt = String::new();
    for (index, line) in text.lines().enumerate() {
        if index == start + 1 {
            rebuilt.push_str(&generated);
        }
        if index > start && index < end {
            continue;
        }
        rebuilt.push_str(line);
        rebuilt.push('\n');
    }
    if std::fs::write(&path, rebuilt).is_err() {
        emit(
            &mut std::io::stdout(),
            &[problem(
                "notice_unreadable",
                format!("cannot write {}", path.display()),
                format!("無法寫入 {}", path.display()),
            )],
        );
        return 1;
    }
    println!(
        "check-notice: wrote {count} crate entries to {}",
        scrub_diagnostic(&path.display().to_string())
    );
    // The file keeps the exact generated text; the stdout echo is a
    // diagnostic, so credential-shaped manifest values are redacted.
    // No truncation here: the echo mirrors the written block.
    print!("{}", redact(&generated));
    0
}

#[cfg(test)]
mod tests {
    use super::super::tests::entry;
    use super::*;

    fn vendored(
        name: &str,
        version: &str,
        license: &str,
        attribution: &[&str],
    ) -> ((String, String), Entry) {
        (
            (name.to_string(), version.to_string()),
            Entry {
                name: name.to_string(),
                version: version.to_string(),
                license: license.to_string(),
                vendored: true,
                attribution: attribution.iter().map(|a| a.to_string()).collect(),
                authors: String::new(),
                dir: PathBuf::new(),
                texts: None,
                optional: false,
                missing_reason: None,
            },
        )
    }

    fn notice_of(lines: &[&str]) -> String {
        let mut text =
            "wefton\nCopyright 2026 the wefton authors\n\nThird-party components shipped\n\n"
                .to_string();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str(
            "\nDevelopment tools (not shipped)\n\ncargo-nextest 0.9.151 (Apache-2.0 OR MIT)\n",
        );
        text
    }

    #[test]
    fn parse_accepts_entries_with_attribution_and_markers() {
        let parsed = parse_notice(&notice_of(&[
            "oxllm 0.1.33 (Apache-2.0); forked; license: crates/gateway/LICENSE",
            "--- crates linked into the release binary (generated) ---",
            "ignore 0.4.25 (Unlicense OR MIT)",
            "ring 0.17.14 (Apache-2.0 AND ISC)",
            "icu_normalizer 1.5.0 ((MIT OR Apache-2.0) AND Unicode-3.0)",
        ]))
        .unwrap();
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].name, "oxllm");
        assert_eq!(parsed[0].license, "Apache-2.0");
        assert_eq!(parsed[3].license, "(MIT OR Apache-2.0) AND Unicode-3.0");
    }

    #[test]
    fn parse_accepts_crlf_and_rejects_malformed_lines() {
        let mut text = notice_of(&["ignore 0.4.25 (Unlicense OR MIT)"]);
        assert!(parse_notice(&text).is_ok());
        text = text.replace("\n", "\r\n");
        assert!(parse_notice(&text).is_ok());
        for bad in [
            "ignore",
            "ignore 0.4.25",
            "ignore 0.4.25 MIT",
            "ignore 0.4.25 (MIT",
            "ignore 0.4.25 ()",
            "ignore has space 1.0 (MIT)",
        ] {
            let err = parse_notice(&notice_of(&[bad])).expect_err(bad);
            assert_eq!(err.reason, "notice_format", "{bad}");
            assert!(!err.en.is_empty() && !err.zh.is_empty() && err.en != err.zh);
        }
        let err = parse_notice("no sections here\n").expect_err("missing section");
        assert_eq!(err.reason, "notice_section_missing");
    }

    #[test]
    fn verify_passes_on_exact_set() {
        let expected: BTreeMap<(String, String), Entry> = [
            entry("ignore", "0.4.25", "Unlicense OR MIT"),
            vendored(
                "oxllm",
                "0.1.33",
                "Apache-2.0",
                &["crates/gateway/LICENSE", "crates/gateway/NOTICE"],
            ),
        ]
        .into_iter()
        .collect();
        let parsed = parse_notice(&notice_of(&[
            "oxllm 0.1.33 (Apache-2.0); forked; license: crates/gateway/LICENSE; notice: crates/gateway/NOTICE",
            "ignore 0.4.25 (Unlicense OR MIT)",
        ]))
        .unwrap();
        assert!(verify(&expected, &parsed).is_empty());
    }

    #[test]
    fn verify_reports_missing_version_license_stale_and_attribution() {
        let expected: BTreeMap<(String, String), Entry> = [
            entry("ignore", "0.4.25", "Unlicense OR MIT"),
            vendored(
                "oxllm",
                "0.1.33",
                "Apache-2.0",
                &["crates/gateway/LICENSE", "crates/gateway/NOTICE"],
            ),
        ]
        .into_iter()
        .collect();
        let parsed = parse_notice(&notice_of(&[
            "oxllm 0.1.33 (Apache-2.0); forked",
            "ignore 0.4.26 (Unlicense OR MIT)",
            "stale-crate 1.0.0 (MIT)",
        ]))
        .unwrap();
        let problems = verify(&expected, &parsed);
        let reasons: Vec<&str> = problems.iter().map(|p| p.reason).collect();
        assert!(reasons.contains(&"notice_version_mismatch"), "{reasons:?}");
        assert!(
            reasons.contains(&"notice_attribution_missing"),
            "{reasons:?}"
        );
        assert!(reasons.contains(&"notice_stale_entry"), "{reasons:?}");
        assert!(!reasons.contains(&"notice_entry_missing"), "{reasons:?}");
        for item in &problems {
            assert!(!item.en.is_empty() && !item.zh.is_empty() && item.en != item.zh);
        }

        let expected: BTreeMap<(String, String), Entry> =
            [entry("ring", "0.17.14", "Apache-2.0 AND ISC")]
                .into_iter()
                .collect();
        let parsed = parse_notice(&notice_of(&["ring 0.17.14 (MIT)"])).unwrap();
        let problems = verify(&expected, &parsed);
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].reason, "notice_license_mismatch");

        let parsed = parse_notice(&notice_of(&[])).unwrap();
        let problems = verify(&expected, &parsed);
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].reason, "notice_entry_missing");
        assert!(problems[0].en.contains("ring 0.17.14"));
    }
}

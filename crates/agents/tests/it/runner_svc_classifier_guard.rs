//! The data-folder reason strings belong to one classifier: no production
//! line in `runner_svc` compares them except `classify_store_error`.
//! Lives here (not in `src/`) because the S2 source rule forbids `std::fs`
//! in the library, tests included; integration tests may read sources.

/// No production line in `runner_svc` compares the data-folder reason
/// strings except the one classifier: every quoted literal sits on its
/// `const` line (test fixtures live in `#[cfg(test)]` modules, which
/// are skipped), and every use of the two reason constants sits on a
/// `const` line or inside `classify_store_error`.
#[test]
fn only_the_classifier_compares_the_data_dir_reasons() {
    use std::path::PathBuf;
    // Built from fragments so this guard's own lines carry neither the
    // literals nor the constant names it polices.
    let gone_literal = ["\"", "data_dir_", "gone", "\""].concat();
    let unreachable_literal = ["\"", "data_dir_", "unreachable", "\""].concat();
    let gone_id = ["DATA_DIR_GONE", "_REASON"].concat();
    let unreachable_id = ["DATA_DIR_UNREACHABLE", "_REASON"].concat();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("src/runner_svc.rs")];
    let mut stack = vec![root.join("src/runner_svc")];
    while let Some(folder) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder)
            .unwrap_or_else(|_| panic!("runner_svc dir missing: {}", folder.display()))
            .flatten()
            .collect();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    assert!(!files.is_empty());
    for path in &files {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|_| panic!("cannot read {}", path.display()));
        let lines: Vec<&str> = text.lines().collect();
        let test_lines = test_attributed_lines(&lines);
        let classifier = classifier_span(&lines);
        for (number, line) in lines.iter().enumerate() {
            if test_lines[number] {
                continue;
            }
            let name = path
                .strip_prefix(&root)
                .unwrap_or(path)
                .display()
                .to_string();
            if line.contains(&gone_literal) || line.contains(&unreachable_literal) {
                assert!(
                    line.contains("const ")
                        && (line.contains(&gone_id) || line.contains(&unreachable_id)),
                    "{name}:{} compares a data-folder reason outside the classifier: {line}",
                    number + 1
                );
            }
            if line.contains(&gone_id) || line.contains(&unreachable_id) {
                let is_const = line.contains("const ");
                let in_classifier =
                    classifier.is_some_and(|(start, end)| number >= start && number <= end);
                assert!(
                    is_const || in_classifier,
                    "{name}:{} compares a data-folder reason outside the classifier: {line}",
                    number + 1
                );
            }
        }
    }
}

/// Lines belonging to `#[cfg(test)]` / `#[test]` items, skipped by the
/// guard: fixtures construct the reasons, they never compare them.
fn test_attributed_lines(lines: &[&str]) -> Vec<bool> {
    let mut skip = vec![false; lines.len()];
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        if !trimmed.starts_with("#[cfg(test") && !trimmed.starts_with("#[test") {
            index += 1;
            continue;
        }
        let mut look = index;
        while look < lines.len() && lines[look].trim_start().starts_with("#[") {
            look += 1;
        }
        let Some(item) = lines.get(look) else {
            break;
        };
        let item = item.trim_start();
        if !(item.starts_with("mod ") || item.starts_with("fn ")) {
            index += 1;
            continue;
        }
        // A declaration without a body (`mod x;`) skips its own lines only.
        if !item.contains('{') {
            for flag in skip.iter_mut().take(look + 1).skip(index) {
                *flag = true;
            }
            index = look + 1;
            continue;
        }
        let mut depth = 0i32;
        let mut at = index;
        loop {
            depth += brace_delta(lines[at]);
            skip[at] = true;
            at += 1;
            if at >= lines.len() {
                break;
            }
            // Past the `mod`/`fn` line the body opened: it ends when
            // the depth returns to zero.
            if depth <= 0 && at > look {
                break;
            }
        }
        index = at;
    }
    skip
}

/// The line span of `fn classify_store_error`, by brace depth. The
/// classifier body holds no braces in strings, so plain counting finds
/// it; the short span asserts that stays true.
fn classifier_span(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|line| {
        line.contains("fn classify_store_error") && !line.trim_start().starts_with("//")
    })?;
    let mut depth = 0i32;
    for (offset, line) in lines.iter().enumerate().skip(start) {
        depth += brace_delta(line);
        if depth == 0 && offset > start {
            assert!(
                offset - start < 30,
                "the classifier grew braces in strings; teach the guard"
            );
            return Some((start, offset));
        }
    }
    None
}

/// The brace delta of one line outside strings and comments. A `'`
/// opens a char literal only for `'x'` and escapes, never for a
/// lifetime or a loop label.
fn brace_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut chars = line.chars().peekable();
    let mut string = false;
    let mut character = false;
    let mut escaped = false;
    while let Some(char) = chars.next() {
        if string {
            if escaped {
                escaped = false;
            } else if char == '\\' {
                escaped = true;
            } else if char == '"' {
                string = false;
            }
            continue;
        }
        if character {
            if escaped {
                escaped = false;
            } else if char == '\\' {
                escaped = true;
            } else if char == '\'' {
                character = false;
            }
            continue;
        }
        if char == '/' && chars.peek() == Some(&'/') {
            break;
        }
        if char == '"' {
            string = true;
            continue;
        }
        if char == '\'' {
            let mut probe = chars.clone();
            let opens = match probe.next() {
                Some('\\') => true,
                Some(_) => probe.next() == Some('\''),
                None => false,
            };
            if opens {
                character = true;
            }
            continue;
        }
        if char == '{' {
            delta += 1;
        } else if char == '}' {
            delta -= 1;
        }
    }
    delta
}

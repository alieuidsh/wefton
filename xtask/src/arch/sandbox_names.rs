//! A test that leaves early where no sandbox can start must say so in its
//! name (`real_iso_`), so that the job with a real sandbox runs it. A call
//! of the skip anywhere else would be a test that passes without testing.

use std::io::Write;
use std::path::Path;

const SKIP: &str = "skip_unmapped_root";
const PREFIX: &str = "real_iso_";

/// Name of the function a declaration line introduces.
fn declared(line: &str) -> Option<&str> {
    let mut rest = line.trim_start();
    for word in ["pub(crate) ", "pub(super) ", "pub ", "async ", "unsafe "] {
        rest = rest.strip_prefix(word).unwrap_or(rest);
    }
    let name = rest.strip_prefix("fn ")?;
    name.split(['(', '<']).next()
}

/// The code before a `//` comment. A `//` inside a string literal is text,
/// not a comment, so a string on the line cannot hide the call after it.
fn uncommented(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (at, got) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if got == '\\' {
                escaped = true;
            } else if got == '"' {
                in_string = false;
            }
        } else if got == '"' {
            in_string = true;
        } else if got == '/' && line[at + 1..].starts_with('/') {
            return &line[..at];
        }
    }
    line
}

/// Whether the line calls `name`: the name starts a word and an opening
/// paren (after any spaces) follows it.
fn calls(code: &str, name: &str) -> bool {
    let mut rest = code;
    while let Some(at) = rest.find(name) {
        let before = rest[..at].chars().last();
        let after = rest[at + name.len()..].trim_start();
        if before.is_none_or(|got| !(got.is_alphanumeric() || got == '_')) && after.starts_with('(')
        {
            return true;
        }
        rest = &rest[at + name.len()..];
    }
    false
}

/// The other names `skip_unmapped_root` is called by in this file: `use`
/// renames (`use harness::skip_unmapped_root as skip_it`) and `let` bindings
/// of the bare function (`let skip = skip_unmapped_root;`).
fn aliases(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let code = uncommented(line).trim_start();
        if let Some(rest) = code.strip_prefix("use ")
            && rest.contains(SKIP)
            && let Some((_, alias)) = rest.rsplit_once(" as ")
        {
            let name: String = alias
                .chars()
                .take_while(|got| got.is_alphanumeric() || *got == '_')
                .collect();
            if !name.is_empty() {
                out.push(name);
            }
        }
        if let Some(rest) = code.strip_prefix("let ")
            && let Some((_, value)) = rest.split_once('=')
            && value.contains(SKIP)
            && !value.contains('(')
        {
            let target = rest.strip_prefix("mut ").unwrap_or(rest);
            let name: String = target
                .chars()
                .take_while(|got| got.is_alphanumeric() || *got == '_')
                .collect();
            if !name.is_empty() {
                out.push(name);
            }
        }
    }
    out
}

/// The calls in `text` that sit in a function without the prefix, as
/// (line number, function name).
fn misnamed(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let nicknames = aliases(text);
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut found = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let code = uncommented(line);
        if declared(code).is_some() {
            continue;
        }
        let called = calls(code, SKIP) || nicknames.iter().any(|nickname| calls(code, nickname));
        if !called {
            continue;
        }
        let name = lines[..number]
            .iter()
            .rev()
            .filter(|above| indent(above) < indent(line))
            .find_map(|above| declared(above))
            .unwrap_or("");
        if !name.starts_with(PREFIX) {
            found.push((number + 1, name.to_owned()));
        }
    }
    found
}

pub fn check(root: &Path, scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let crates = root.join("crates");
    let mut code = 0;
    for entry in &scan.entries {
        let path = &entry.path;
        if !path.starts_with(&crates) || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for (line, name) in misnamed(&text) {
            let shown = path.strip_prefix(root).unwrap_or(path).display();
            let _ = writeln!(
                out,
                "FAIL check-src {shown}:{line} `{name}` skips without a sandbox: name the test {PREFIX}*"
            );
            code = 1;
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::misnamed;

    #[test]
    fn only_a_named_test_may_skip() {
        let named = "#[test]\nfn real_iso_runs() {\n    if skip_unmapped_root() {\n        return;\n    }\n}\n";
        assert!(misnamed(named).is_empty());
        let plain =
            "#[test]\nfn runs() {\n    if skip_unmapped_root() {\n        return;\n    }\n}\n";
        assert_eq!(misnamed(plain), [(3, "runs".to_owned())]);
        let helper = "fn setup() {\n    if !harness::skip_unmapped_root() {\n    }\n}\n";
        assert_eq!(misnamed(helper), [(2, "setup".to_owned())]);
        let declaration = "pub fn skip_unmapped_root() -> bool {\n    // skip_unmapped_root()\n}\n";
        assert!(misnamed(declaration).is_empty());
    }

    #[test]
    fn renamed_spaced_and_string_masked_skips_are_seen() {
        let aliased = "use harness::skip_unmapped_root as skip_it;\n#[test]\nfn runs() {\n    if skip_it() {\n        return;\n    }\n}\n";
        assert_eq!(misnamed(aliased), [(4, "runs".to_owned())]);
        let aliased_named = "use harness::skip_unmapped_root as skip_it;\n#[test]\nfn real_iso_runs() {\n    if skip_it() {\n        return;\n    }\n}\n";
        assert!(misnamed(aliased_named).is_empty());
        let bound = "#[test]\nfn runs() {\n    let skip = skip_unmapped_root;\n    if skip() {\n        return;\n    }\n}\n";
        assert_eq!(misnamed(bound), [(4, "runs".to_owned())]);
        let spaced =
            "#[test]\nfn runs() {\n    if skip_unmapped_root () {\n        return;\n    }\n}\n";
        assert_eq!(misnamed(spaced), [(3, "runs".to_owned())]);
        let masked = "#[test]\nfn runs() {\n    let url = \"http://example.invalid\"; if skip_unmapped_root() {\n        return;\n    }\n}\n";
        assert_eq!(misnamed(masked), [(3, "runs".to_owned())]);
        let commented = "#[test]\nfn runs() {\n    // if skip_unmapped_root() {\n}\n";
        assert!(misnamed(commented).is_empty());
        let longer = "#[test]\nfn runs() {\n    if my_skip_unmapped_root() {\n    }\n}\n";
        assert!(misnamed(longer).is_empty());
    }
}

//! No product source file outside `crates/feature-ports/src/main_ref.rs` (and the
//! release's keyless runtime-list trust anchors) may spell `"refs/heads/main"`.

use std::io::Write;
use std::path::Path;

const NEEDLE: &str = "refs/heads/main";
const ALLOWED: &[&str] = &[
    "crates/feature-ports/src/main_ref.rs",
    "crates/contracts/src/runtime_list/keyless/trust.rs",
    "crates/contracts/src/runtime_list/keyless/certificate.rs",
];

fn product_part(text: &str) -> &str {
    let mut offset = 0usize;
    let lines: Vec<&str> = text.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let attr = line.trim_start();
        if (attr.starts_with("#[cfg(test") || attr.starts_with("#[cfg(all(test"))
            && lines[idx + 1..]
                .iter()
                .find(|next| !next.trim_start().starts_with("#["))
                .is_some_and(|next| next.trim_end().ends_with('{') && next.contains("mod "))
        {
            return &text[..offset];
        }
        offset += line.len();
        if offset < text.len() && text.as_bytes()[offset] == b'\r' {
            offset += 1;
        }
        if offset < text.len() && text.as_bytes()[offset] == b'\n' {
            offset += 1;
        }
    }
    text
}

fn is_allowed(rel: &str) -> bool {
    ALLOWED.contains(&rel)
}

fn is_test_file(rel: &str) -> bool {
    rel.contains("/tests/") || rel.ends_with("_tests.rs") || rel.ends_with("/tests.rs")
}

fn scan_text(rel: &str, text: &str) -> Vec<usize> {
    if is_allowed(rel) || is_test_file(rel) {
        return Vec::new();
    }
    let body = product_part(text);
    body.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(NEEDLE))
        .map(|(idx, _)| idx + 1)
        .collect()
}

pub fn check(root: &Path, scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let crates = root.join("crates");
    let mut code = 0;
    for entry in &scan.entries {
        let path = &entry.path;
        if !path.starts_with(&crates) || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("crates/testkit/") || !rel.contains("/src/") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in scan_text(&rel, &text) {
            let _ = writeln!(
                out,
                "FAIL check-src {rel}:{line} hard-codes {NEEDLE}; resolve the project's main branch via wefton_feature_ports::main_ref"
            );
            code = 1;
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::scan_text;

    #[test]
    fn forbids_refs_heads_main_outside_allowlist() {
        let bad = "const X: &str = \"refs/heads/main\";\n";
        assert_eq!(scan_text("crates/wefton/src/foo.rs", bad), vec![1]);
        assert!(scan_text("crates/feature-ports/src/main_ref.rs", bad).is_empty());
        assert!(scan_text("crates/contracts/src/runtime_list/keyless/trust.rs", bad).is_empty());
        assert!(
            scan_text(
                "crates/contracts/src/runtime_list/keyless/certificate.rs",
                bad
            )
            .is_empty()
        );
        assert!(scan_text("crates/wefton/src/foo_tests.rs", bad).is_empty());
        let with_inline_test =
            "fn ok() {}\n#[cfg(test)]\nmod tests {\n    const X: &str = \"refs/heads/main\";\n}\n";
        assert!(scan_text("crates/wefton/src/foo.rs", with_inline_test).is_empty());
    }
}

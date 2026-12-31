//! No product source file outside `crates/feature-ports/src/main_ref.rs` (and the
//! release's keyless runtime-list trust anchors) may spell `"refs/heads/main"`.

use std::path::{Path, PathBuf};

const ALLOWED: &[&str] = &[
    "feature-ports/src/main_ref.rs",
    "contracts/src/runtime_list/keyless/trust.rs",
    "contracts/src/runtime_list/keyless/certificate.rs",
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            out.push(path);
        }
    }
}

/// The source up to its first inline test module.
fn product_part(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let end = (0..lines.len())
        .find(|&at| {
            let attribute = lines[at].trim_start();
            (attribute.starts_with("#[cfg(test") || attribute.starts_with("#[cfg(all(test"))
                && lines[at + 1..]
                    .iter()
                    .find(|line| !line.trim_start().starts_with("#["))
                    .is_some_and(|line| line.trim_end().ends_with('{') && line.contains("mod "))
        })
        .unwrap_or(lines.len());
    lines[..end].join("\n")
}

#[test]
fn refs_heads_main_lives_only_in_the_one_function() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let krate = entry.unwrap().path();
        if krate.file_name().unwrap() != "testkit" && krate.join("src").is_dir() {
            sources(&krate.join("src"), &mut files);
        }
    }
    assert!(files.len() > 100, "sources were not found");
    let mut found = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(crates)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if ALLOWED.contains(&rel.as_str()) {
            continue;
        }
        let text = product_part(&std::fs::read_to_string(&file).unwrap());
        for (idx, line) in text.lines().enumerate() {
            if line.contains("refs/heads/main") {
                found.push(format!("{rel}:{}: {line}", idx + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "refs/heads/main found outside wefton_feature_ports::main_ref:\n{}",
        found.join("\n")
    );
}

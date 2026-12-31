//! ACCEPTANCE:
use std::{fs, path::Path};

#[test]
fn missing_docs_is_not_enabled() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .parent()
        .expect("workspace root");
    let mut pending = vec![root.join("Cargo.toml")];
    for entry in fs::read_dir(root.join("crates")).expect("read crates") {
        let crate_dir = entry.expect("read crate entry").path();
        pending.push(crate_dir);
    }
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                fs::read_dir(&path)
                    .expect("read source directory")
                    .map(|entry| entry.expect("read source entry").path()),
            );
        } else if path.is_file()
            && (path.extension().is_some_and(|ext| ext == "rs")
                || path.file_name().is_some_and(|name| name == "Cargo.toml"))
        {
            let text = fs::read_to_string(&path).expect("read lint configuration");
            if path.extension().is_some_and(|ext| ext == "rs") {
                let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                for level in ["warn(", "deny(", "forbid("] {
                    for suffix in compact.split(level).skip(1) {
                        let lints = suffix.split(')').next().unwrap_or("");
                        assert!(
                            !lints.split(',').any(|lint| lint == "missing_docs"),
                            "missing_docs enabled in {}",
                            path.display()
                        );
                    }
                }
            } else if path.file_name().is_some_and(|name| name == "Cargo.toml") {
                let mut lint_section = false;
                for line in text.lines() {
                    let line = line.split('#').next().unwrap_or("").trim();
                    if line.starts_with('[') {
                        lint_section = line == "[workspace.lints.rust]"
                            || line == "[lints.rust]"
                            || line == "[lints]";
                    } else if lint_section {
                        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
                        assert!(
                            !compact.starts_with("missing_docs=")
                                || !(compact.contains("\"warn\"")
                                    || compact.contains("\"deny\"")
                                    || compact.contains("\"forbid\"")),
                            "missing_docs enabled in {}: {line}",
                            path.display()
                        );
                    }
                }
            }
        }
    }
}

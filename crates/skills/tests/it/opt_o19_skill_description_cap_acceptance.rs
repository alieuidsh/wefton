//! ACCEPTANCE:
use std::path::{Path, PathBuf};

use wefton_skill_rules::skill_description::{DESCRIPTION_CAP, check_description};

fn sized_description(total: usize) -> String {
    let tail = "; use when a task needs tables";
    let head = total - tail.chars().count();
    format!("{}{tail}", "x".repeat(head))
}

fn shipped_skill_files(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    assert!(depth <= 4, "asset walk depth bound exceeded at {root:?}");
    assert!(out.len() <= 64, "asset walk file bound exceeded");
    for entry in std::fs::read_dir(root).expect("read assets/skills") {
        let path = entry.expect("asset entry").path();
        if path.is_dir() {
            shipped_skill_files(&path, depth + 1, out);
        } else if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("skill.md"))
        {
            out.push(path);
        }
    }
}

fn frontmatter_description(text: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()? != "---" {
        return None;
    }
    for line in lines {
        if line == "---" {
            return None;
        }
        if let Some(value) = line.strip_prefix("description:") {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            return Some(value.to_string());
        }
    }
    None
}

#[test]
fn opt_o19_skill_description_cap_acceptance() {
    // (1) Table test on check_description.
    let valid_en = "Extracts tables from PDF files; use when a task mentions PDF tables.";
    assert!(check_description(valid_en));
    assert!(check_description("Does X; USE WHEN Y happens"));
    assert!(check_description("從 PDF 萃取表格；適用於需要表格的任務"));
    assert!(check_description("從 PDF 萃取表格；使用時機為處理文件時"));
    assert!(check_description(&sized_description(200)));
    assert!(!check_description(""));
    assert!(!check_description("   "));
    assert!(!check_description(&sized_description(201)));
    assert!(!check_description("Extracts tables from PDF files."));
    assert!(!check_description("use when a task mentions PDF tables"));
    assert!(check_description(
        valid_en.replace("; use", ";   use").as_str()
    ));
    assert!(!check_description(
        "Extracts tables; use when\na task mentions tables"
    ));
    assert!(!check_description(
        "Extracts tables; use when a task\u{1}mentions tables"
    ));
    assert_eq!(DESCRIPTION_CAP, 200);

    // (3) Shipped template and every shipped skill file pass.
    let assets = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("assets/skills");
    let mut files = Vec::new();
    shipped_skill_files(&assets, 0, &mut files);
    assert!(!files.is_empty(), "bounded walk found shipped skill files");
    assert!(
        files.iter().any(|p| p.ends_with("new-skill/skill.md")),
        "template included in walk: {files:?}"
    );
    for file in &files {
        let text = std::fs::read_to_string(file).expect("read shipped skill");
        let description = frontmatter_description(&text).expect("shipped skill has a description");
        assert!(
            check_description(&description),
            "{} description must pass: {description:?}",
            file.display()
        );
    }
}

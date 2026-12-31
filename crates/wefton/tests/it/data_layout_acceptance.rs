//! The list of what wefton makes in its data folder keeps up with the code and the documents:
//! a name joined to the data folder anywhere in the program has to be on it.
use std::path::{Path, PathBuf};
use wefton_foundation::data_layout::{FILES, FOLDERS, PATTERNS, made_by_wefton};

/// How the program spells "the data folder" right before it names something in it.
const BASES: [&str; 5] = [
    "data_dir.join(",
    "data_dir().join(",
    "data_root.join(",
    "bound_data_root()?.join(",
    "data_dir_identity).join(",
];

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(name.as_str(), "tests" | "target") {
                sources(&path, found);
            }
        } else if name.ends_with(".rs") && !name.contains("test") && !name.contains("e2e") {
            found.push(path);
        }
    }
}

/// `name` for `"name/..."`, or for a constant declared with that text somewhere.
fn named(argument: &str, constants: &[(String, String)]) -> Option<String> {
    let text = if let Some(rest) = argument.strip_prefix('"') {
        rest.split('"').next()?.to_owned()
    } else {
        let word: String = argument
            .rsplit("::")
            .next()?
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || *c == '_')
            .collect();
        constants.iter().find(|(name, _)| *name == word)?.1.clone()
    };
    text.split('/').next().map(str::to_owned)
}

#[test]
fn every_name_the_program_joins_to_the_data_folder_is_on_the_list() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    sources(&crates, &mut files);
    // Only the program's own code: a test module at the end of a file makes fixtures.
    let texts: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|path| {
            let mut text = std::fs::read_to_string(&path).unwrap();
            if let Some(tests) = text.find("#[cfg(test)]\nmod ") {
                text.truncate(tests);
            }
            (path, text)
        })
        .collect();
    let constants: Vec<(String, String)> = texts
        .iter()
        .flat_map(|(_, text)| text.lines())
        .filter_map(|line| {
            let (name, rest) = line.split_once("const ")?.1.split_once(": &str = \"")?;
            Some((name.to_owned(), rest.split('"').next()?.to_owned()))
        })
        .collect();
    let mut unlisted = Vec::new();
    let mut seen = 0;
    for (path, text) in &texts {
        for base in BASES {
            for (at, _) in text.match_indices(base) {
                let argument = text[at + base.len()..].trim_start();
                if let Some(name) = named(argument, &constants) {
                    seen += 1;
                    if !made_by_wefton(&name) && !name.starts_with('.') {
                        unlisted.push(format!("{name} ({})", path.display()));
                    }
                }
            }
        }
    }
    assert!(seen > 40, "the scan no longer finds the joins: {seen}");
    assert!(
        unlisted.is_empty(),
        "add to wefton_foundation::data_layout: {unlisted:#?}"
    );
}

#[test]
fn the_documents_show_the_whole_list() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    for file in ["data-folder.md", "data-folder.zh-TW.md"] {
        let text = std::fs::read_to_string(docs.join(file)).unwrap();
        let patterns = PATTERNS.iter().map(|(start, end)| format!("{start}*{end}"));
        for name in FOLDERS
            .iter()
            .chain(FILES)
            .map(|name| (*name).to_owned())
            .chain(patterns)
        {
            assert!(text.contains(&format!("`{name}`")), "{file}: `{name}`");
        }
    }
}

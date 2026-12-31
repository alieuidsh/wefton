//! What a project's own files name outside its folder: links that lead out, path
//! dependencies, data folders in its settings. A file of the project is only a
//! word of whoever wrote it, so nothing here opens by itself: the list is worked
//! out from the files each time and the leader opens all or part of it with
//! `wefton home open --proposed`.

use std::path::{Component, Path, PathBuf};

use wefton_isolation_backends::home_view::{Closed, judge_opening};

const MAX_FILES: usize = 4096;
const MAX_DEPTH: usize = 4;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_PROPOSALS: usize = 32;
const SKIPPED: [&str; 6] = [
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
];

pub struct Proposal {
    pub path: PathBuf,
    /// The project's file that names it, relative to the project.
    pub named_by: String,
    /// Why it cannot be opened (a reason of `home_view`), when it cannot.
    pub closed: Option<Closed>,
}

/// Bounded: files, depth, bytes of a file, the length of the list, and time.
pub fn proposals(project: &Path, homes: &[PathBuf], data_dir: &Path) -> Vec<Proposal> {
    let found = {
        let project = project.to_owned();
        let limit = std::time::Duration::from_secs(20);
        wefton_isolation_backends::home_view::within(limit, move || named_outside(&project))
    };
    found
        .unwrap_or_default()
        .into_iter()
        .map(|(path, named_by)| Proposal {
            closed: judge_opening(&path, homes, data_dir).err(),
            path,
            named_by,
        })
        .collect()
}

fn named_outside(project: &Path) -> Vec<(PathBuf, String)> {
    let Ok(project) = project.canonicalize() else {
        return Vec::new();
    };
    let mut found: Vec<(PathBuf, String)> = Vec::new();
    let mut folders = vec![(project.clone(), 0)];
    let mut seen = 0;
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_FILES || found.len() >= MAX_PROPOSALS {
                folders.clear();
                break;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let named_by = path
                .strip_prefix(&project)
                .unwrap_or(&path)
                .display()
                .to_string();
            let mut named = Vec::new();
            if kind.is_symlink() {
                named.push(path.clone());
            } else if kind.is_dir() {
                if depth < MAX_DEPTH && !SKIPPED.iter().any(|name| entry.file_name() == *name) {
                    folders.push((path, depth + 1));
                }
            } else if kind.is_file()
                && is_settings(&path)
                && entry
                    .metadata()
                    .is_ok_and(|meta| meta.len() <= MAX_FILE_BYTES)
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                named.extend(paths_in(&text).map(|word| folder.join(word)));
            }
            for path in named {
                if let Ok(real) = path.canonicalize()
                    && !real.starts_with(&project)
                    && !project.starts_with(&real)
                    && !visible_anyway(&real)
                    && !found.iter().any(|(known, _)| real.starts_with(known))
                {
                    found.push((real, named_by.clone()));
                }
            }
        }
    }
    found.sort();
    found.truncate(MAX_PROPOSALS);
    found
}

/// What the project's files name and a turn has only under `/host`: a build that
/// needs the named path itself fails there.
pub(crate) fn named_elsewhere(
    project: &Path,
    homes: &[PathBuf],
    data_dir: &Path,
    opened: &[PathBuf],
) -> Vec<Proposal> {
    use wefton_isolation_backends::home_view::has_own_place;
    if opened.iter().all(|path| has_own_place(path)) {
        return Vec::new();
    }
    let mut named = proposals(project, homes, data_dir);
    named.retain(|one| {
        let open = |path: &PathBuf| one.path.starts_with(path) && !has_own_place(path);
        one.closed.is_none() && opened.iter().any(open)
    });
    named
}

fn is_settings(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let kind = path.extension().and_then(|kind| kind.to_str());
    matches!(
        kind,
        Some("toml" | "json" | "yaml" | "yml" | "cfg" | "ini" | "mod" | "work" | "cmake")
    ) || name.is_some_and(|name| {
        name == "CMakeLists.txt" || (name.starts_with("requirements") && name.ends_with(".txt"))
    })
}

/// Every word that is spelled like a path that may lead out.
fn paths_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "\"'`,;=()[]{}<>".contains(c))
        .map(|word| {
            ["file:", "link:", "portal:"]
                .iter()
                .find_map(|scheme| word.strip_prefix(scheme))
                .unwrap_or(word)
        })
        .filter(|word| {
            word.len() > 2
                && word.len() <= 1024
                && !word.starts_with("//")
                && (word.starts_with('/') || word.split('/').any(|part| part == ".."))
        })
}

/// The system folders are in every sandbox; the live ones never are.
fn visible_anyway(path: &Path) -> bool {
    let first = path.components().find_map(|part| match part {
        Component::Normal(name) => name.to_str(),
        _ => None,
    });
    matches!(
        first,
        None | Some(
            "usr"
                | "bin"
                | "sbin"
                | "lib"
                | "lib32"
                | "lib64"
                | "etc"
                | "dev"
                | "proc"
                | "sys"
                | "run"
        )
    ) || path == Path::new("/tmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_files_of_a_project_name_is_proposed_and_judged() {
        let root = std::env::temp_dir().join(format!("wefton-proposals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["home/app/src", "home/lib", "srv/data", "srv/linked", "data"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let app = root.join("home/app");
        std::fs::write(
            app.join("Cargo.toml"),
            "[dependencies]\nlib = { path = \"../lib\" }\nnone = { path = \"../absent\" }\n",
        )
        .unwrap();
        std::fs::write(
            app.join("settings.yaml"),
            format!(
                "data: {}/srv/data\nhome: {}/home\nown: ./src\n",
                root.display(),
                root.display()
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(root.join("srv/linked"), app.join("out")).unwrap();
        let homes = [root.join("home")];
        let list = proposals(&app, &homes, &root.join("data"));
        let named: Vec<_> = list
            .iter()
            .map(|one| {
                let path = one.path.strip_prefix(&root).unwrap().to_str().unwrap();
                (path, one.named_by.as_str())
            })
            .collect();
        // The home holds the project, so it is not even proposed.
        assert_eq!(
            named,
            [
                ("home/lib", "Cargo.toml"),
                ("srv/data", "settings.yaml"),
                ("srv/linked", "out"),
            ]
        );
        #[cfg(target_os = "linux")]
        assert!(list.iter().all(|one| one.closed.is_none()));
        let _ = std::fs::remove_dir_all(&root);
    }
}

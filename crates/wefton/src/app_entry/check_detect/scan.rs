use super::{
    MAX_PACKAGE_JSON_BYTES,
    catalog::{Folder, RULES, Rule, Workspace},
    package_refusal,
};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::filesystem::{FilesystemBoundary, ListedEntry, ListedKind};

// Bound work on the synchronous path even in a generated tree. Breadth
// first so a deep first project cannot hide its siblings.
const MAX_DIRS: usize = 256;
const MAX_DEPTH: usize = 4;
const MAX_ENTRIES: usize = 16_384;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_CHECKS: usize = 20;

/// The pinned checkout and an explicitly selected Git commit share the
/// traversal, budgets, marker parsing and check naming rules.
pub(super) trait Source {
    fn entries(
        &mut self,
        path: &Path,
        limit: usize,
        names: usize,
    ) -> Result<Option<Vec<ListedEntry>>, WeftonError>;
    fn contents(&self, path: &Path, limit: usize) -> Result<Vec<u8>, WeftonError>;
}

impl Source for &(dyn FilesystemBoundary + '_) {
    fn entries(
        &mut self,
        path: &Path,
        limit: usize,
        names: usize,
    ) -> Result<Option<Vec<ListedEntry>>, WeftonError> {
        Ok(self.list_entries_bounded(path, limit, names).ok())
    }

    fn contents(&self, path: &Path, limit: usize) -> Result<Vec<u8>, WeftonError> {
        self.read_bounded(path, limit)
    }
}

#[derive(Default)]
pub(super) struct Scan {
    pub definitions: BTreeMap<String, JsonValue>,
    pub missing: Vec<(&'static str, &'static str)>,
    pub incomplete: bool,
}

fn ignore(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "vendor"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | "venv"
                | "__pycache__"
                | "out"
                | "coverage"
        )
}

fn python_file(name: &str) -> bool {
    name.ends_with(".py") && (name.starts_with("test") || name.ends_with("_test.py"))
}

// Keep the two signals independent: unittest discovery skips module-level
// tests even when the same file also defines a TestCase.
fn python_tests(body: &str) -> (bool, bool) {
    let mut plain = false;
    let mut method = false;
    for line in body.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim_start();
        let mut words = trimmed.split_ascii_whitespace();
        let first = words.next();
        let keyword = if first == Some("async") {
            words.next()
        } else {
            first
        };
        if keyword == Some("def") && words.next().is_some_and(|name| name.starts_with("test")) {
            if line == trimmed {
                plain = true;
            } else {
                method = true;
            }
        }
    }
    (plain, method)
}

fn needs_text(name: &str) -> bool {
    matches!(
        name,
        "package.json"
            | "pnpm-workspace.yaml"
            | "composer.json"
            | "pyproject.toml"
            | "setup.cfg"
            | "Makefile"
            | "makefile"
            | "GNUmakefile"
            | "justfile"
            | "Justfile"
            | ".justfile"
            | "CMakeLists.txt"
    ) || python_file(name)
        || ["_test.ts", "_test.js", ".test.ts", ".test.js"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
        || name.ends_with(".csproj")
        || name.ends_with(".fsproj")
        || name.ends_with(".vbproj")
}

fn check_name(path: &Path, tool: &str, known: &BTreeMap<String, JsonValue>) -> String {
    if path.as_os_str().is_empty() && known.is_empty() {
        return "test".into();
    }
    let slug = path
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(25)
        .collect::<String>();
    let base = if slug.is_empty() {
        format!("test-{tool}")
    } else {
        format!("test-{slug}")
    };
    if !known.contains_key(&base) {
        return base;
    }
    let mut n = 2;
    while known.contains_key(&format!("{base}-{n}")) {
        n += 1;
    }
    format!("{base}-{n}")
}

impl Scan {
    fn read(
        &mut self,
        repo: &impl Source,
        folder: &Path,
        name: &str,
        budget: &mut usize,
    ) -> Result<Option<String>, WeftonError> {
        if !needs_text(name) {
            return Ok(Some(String::new()));
        }
        let cap = if name == "package.json" {
            MAX_PACKAGE_JSON_BYTES
        } else {
            128 * 1024
        };
        if *budget < cap + 1 {
            self.incomplete = true;
            return Ok(None);
        }
        let bytes = match repo.contents(&folder.join(name), cap + 1) {
            Ok(bytes) if bytes.len() <= cap => bytes,
            _ if name == "package.json" && folder.as_os_str().is_empty() => {
                return Err(package_refusal());
            }
            _ => {
                *budget -= cap + 1;
                self.incomplete = true;
                return Ok(None);
            }
        };
        *budget -= bytes.len();
        Ok(String::from_utf8(bytes).ok())
    }

    fn add(&mut self, path: &Path, folder: &Folder, available: &impl Fn(&str) -> bool) {
        // Pytest runs unittest classes too, so one folder never gets both
        // checks: when the pytest rule is ready it takes the folder, and
        // unittest only fires when pytest is missing or unmatched.
        let ready = |rule: &Rule| {
            (rule.matches)(folder)
                && std::iter::once(rule.argv[0])
                    .chain(rule.extra.iter().copied())
                    .all(available)
        };
        let pytest_hit = RULES
            .iter()
            .any(|rule| rule.marker == "pytest" && ready(rule));
        for rule in RULES.iter().filter(|rule| (rule.matches)(folder)) {
            if pytest_hit && matches!(rule.marker, "unittest" | "tests/") {
                continue;
            }
            let tool = rule.argv[0];
            if let Some(missing) = std::iter::once(tool)
                .chain(rule.extra.iter().copied())
                .find(|name| !available(name))
            {
                if !self.missing.contains(&(rule.marker, missing)) {
                    self.missing.push((rule.marker, missing));
                }
                continue;
            }
            if self.definitions.len() == MAX_CHECKS {
                self.incomplete = true;
                return;
            }
            let name = check_name(path, tool, &self.definitions);
            let argv = JsonValue::Array(
                rule.argv
                    .iter()
                    .map(|s| JsonValue::String((*s).into()))
                    .collect(),
            );
            let mut fields = BTreeMap::from([("argv".into(), argv)]);
            if !path.as_os_str().is_empty() {
                fields.insert(
                    "cwd".into(),
                    JsonValue::String(path.to_string_lossy().into_owned()),
                );
            }
            self.definitions.insert(name, JsonValue::Object(fields));
        }
    }
}

pub(super) fn find(
    mut repo: impl Source,
    available: impl Fn(&str) -> bool,
) -> Result<Scan, WeftonError> {
    let mut scan = Scan::default();
    let mut queue = VecDeque::from([PathBuf::new()]);
    let mut entries_left = MAX_ENTRIES;
    let mut budget = MAX_BYTES;
    let mut folders = BTreeMap::<PathBuf, Folder>::new();
    let mut order = Vec::new();
    while let Some(path) = queue.pop_front() {
        if entries_left == 0 {
            scan.incomplete = true;
            break;
        }
        let Some(entries) = repo.entries(&path, entries_left.min(4096), 256 * 1024)? else {
            scan.incomplete = true;
            continue;
        };
        entries_left -= entries.len();
        let mut folder = Folder::default();
        for entry in entries {
            let Some(name) = entry.name.to_str() else {
                continue;
            };
            if name.chars().any(char::is_control) || name.contains('\\') {
                continue;
            }
            if name == "package.json"
                && path.as_os_str().is_empty()
                && entry.kind != ListedKind::File
            {
                return Err(package_refusal());
            }
            if entry.kind == ListedKind::Directory && !ignore(name) {
                if queue.len() + order.len() + 1 < MAX_DIRS && path.components().count() < MAX_DEPTH
                {
                    queue.push_back(path.join(name));
                } else {
                    scan.incomplete = true;
                }
            }
            if entry.kind != ListedKind::File {
                continue;
            }
            if let Some(body) = scan.read(&repo, &path, name, &mut budget)? {
                if python_file(name) {
                    let (plain, method) = python_tests(&body);
                    let under_tests = path.ends_with("tests");
                    let python = if under_tests
                        && let Some(parent) = path.parent().and_then(|p| folders.get_mut(p))
                    {
                        &mut parent.python
                    } else {
                        &mut folder.python
                    };
                    let case_style = method
                        && name.starts_with("test")
                        && body.contains("TestCase")
                        && body.contains("unittest");
                    python.plain |= plain || (method && !case_style);
                    python.unittest |= case_style;
                    python.under_tests |= under_tests && case_style;
                }
                if path.ends_with("spec")
                    && name.ends_with("_spec.rb")
                    && let Some(parent) = path.parent().and_then(|p| folders.get_mut(p))
                {
                    parent.files.insert("spec/".into(), String::new());
                }
                folder.files.insert(name.to_owned(), body);
            }
        }
        order.push(path.clone());
        folders.insert(path, folder);
    }
    // Group potential members by their nearest lock, including standalone
    // locks that stop inheritance. Compile only one workspace at a time.
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for path in &order {
        if folders[path].files.contains_key("package.json")
            && folders[path].lock_manager().is_none()
            && let Some(parent) = path.ancestors().skip(1).find_map(|root| {
                folders
                    .get(root)?
                    .lock_manager()
                    .map(|manager| (root, manager))
            })
        {
            groups.entry(parent).or_default().push(path);
        }
    }
    for ((root, manager), members) in groups {
        let workspace = match Workspace::from_lock(&folders[root], manager) {
            Ok(Some(workspace)) => workspace,
            Ok(None) => continue,
            Err(()) => {
                scan.incomplete = true;
                continue;
            }
        };
        for path in members {
            if let Ok(relative) = path.strip_prefix(root)
                && workspace.contains(relative)
                && let Some(folder) = folders.get_mut(path)
            {
                folder.workspace_manager = Some(manager);
            }
        }
    }
    for path in order {
        scan.add(&path, &folders[&path], &available);
    }
    Ok(scan)
}

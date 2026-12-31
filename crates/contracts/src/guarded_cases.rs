//! Test cases shared by every door that asks about a guarded place (launch, report, delivery,
//! a reviewer's repair): each row of the tables, and each way a path can change there. The
//! commits are in memory; `git` answers the few questions the doors ask of them.
//! The including module names the crate `wc`.
#![allow(dead_code)]

use super::wc::{self, host_files, project_autorun as rule};
use std::collections::BTreeMap;

pub const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const TIP: &str = "cccccccccccccccccccccccccccccccccccccccc";

/// What stands at the place. `Plain` is a file, or a folder with one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    Nothing,
    Plain,
    Changed,
    LinkInside,
    LinkElsewhereInside,
    LinkOutside,
    LinkToNothing,
}
use At::*;

pub const ALL: [At; 7] = [
    Nothing,
    Plain,
    Changed,
    LinkInside,
    LinkElsewhereInside,
    LinkOutside,
    LinkToNothing,
];

/// Path to (mode, content).
pub type Tree = BTreeMap<String, (&'static str, String)>;

pub struct Place {
    pub path: String,
    /// The file that changes when something plain stands here.
    pub file: String,
    /// In the table of `project_autorun`: hidden when plain, no link out of the project.
    pub table: bool,
    /// The first part of a row (`.github`): only a link matters.
    pub parent: bool,
}

/// Every row of both tables, the first parts of the rows, and a dot folder of no row.
pub fn places() -> Vec<Place> {
    let mut found: Vec<Place> = Vec::new();
    let mut add = |row: &str, folder: bool, table: bool, parent: bool| {
        let row = row.replace('*', "-x");
        let path = match row.strip_prefix('/') {
            Some(root) => root.to_owned(),
            None => format!("sub/{row}"),
        };
        if found.iter().any(|place| place.path == path) {
            return;
        }
        let file = if folder {
            format!("{path}/x.toml")
        } else {
            path.clone()
        };
        found.push(Place {
            path,
            file,
            table,
            parent,
        });
    };
    for row in rule::FOLDERS {
        add(row.place, true, true, false);
    }
    for row in rule::SETTINGS_FILES {
        add(row.place, false, true, false);
    }
    for parent in [".github", ".vscode"] {
        add(parent, true, false, true);
    }
    for row in host_files::ROWS {
        add(row.place, true, false, false);
    }
    add(".tomorrow", true, false, false);
    found
}

pub fn tree(place: &Place, at: At) -> Tree {
    let folder = place.file != place.path;
    let mut tree: Tree = [
        ("one/x.toml", "one"),
        ("two/x.toml", "two"),
        ("src/a.rs", "a"),
    ]
    .into_iter()
    .map(|(path, text)| (path.to_owned(), ("100644", text.to_owned())))
    .collect();
    let up = "../".repeat(place.path.matches('/').count());
    let inside = |name: &str| format!("{up}{name}{}", if folder { "" } else { "/x.toml" });
    let node = match at {
        Nothing => return tree,
        Plain => (place.file.clone(), ("100644", "plain".to_owned())),
        Changed => (place.file.clone(), ("100644", "changed".to_owned())),
        LinkInside => (place.path.clone(), ("120000", inside("one"))),
        LinkElsewhereInside => (place.path.clone(), ("120000", inside("two"))),
        LinkOutside => (place.path.clone(), ("120000", "/work/payload".to_owned())),
        LinkToNothing => (place.path.clone(), ("120000", inside("gone"))),
    };
    tree.insert(node.0, node.1);
    tree
}

pub fn leads_out(at: At) -> bool {
    matches!(at, LinkOutside | LinkToNothing)
}

pub fn is_link(at: At) -> bool {
    matches!(
        at,
        LinkInside | LinkElsewhereInside | LinkOutside | LinkToNothing
    )
}

/// A change that reaches a guarded place only over links.
pub struct Behind {
    pub what: &'static str,
    pub base: Tree,
    pub tip: Tree,
    /// The path that changes, and the place at which a program finds it.
    pub path: String,
    pub place: String,
    /// The place is one that the launch hides, so the report refuses the change.
    pub hidden: bool,
    /// The launch refuses the tip: a link leads out of the project.
    pub out: bool,
}

/// Files as (path, content); a content `->x` is a link to `x`, `\u{1}` in a path is a byte that
/// is no text.
fn files(rows: &[(&str, &str)]) -> Tree {
    rows.iter()
        .map(|(path, text)| {
            let node = match text.strip_prefix("->") {
                Some(target) => ("120000", target.to_owned()),
                None => ("100644", (*text).to_owned()),
            };
            (named(path), node)
        })
        .collect()
}

fn named(path: &str) -> String {
    let bytes: Vec<u8> = path
        .bytes()
        .map(|byte| if byte == 1 { 0xff } else { byte })
        .collect();
    wc::guarded_set::name_of(&bytes)
}

pub fn behind_links() -> Vec<Behind> {
    // Each row: the files, the path that changes with its new content, the place, hidden, out.
    type Row<'a> = (
        &'static str,
        &'a [(&'a str, &'a str)],
        (&'a str, &'a str),
        &'a str,
        bool,
        bool,
    );
    let rows: &[Row<'_>] = &[
        (
            "a file behind a link",
            &[
                (".vscode/tasks.json", "->../tools/tasks.json"),
                ("tools/tasks.json", "1"),
            ],
            ("tools/tasks.json", "2"),
            ".vscode/tasks.json",
            false,
            false,
        ),
        (
            "a file in a folder behind a link",
            &[(".github", "->gh"), ("gh/workflows/ci.yml", "1")],
            ("gh/workflows/ci.yml", "2"),
            ".github/workflows/ci.yml",
            false,
            false,
        ),
        (
            "the same, hidden at the launch",
            &[(".github", "->gh"), ("gh/hooks/x", "1")],
            ("gh/hooks/x", "2"),
            ".github/hooks/x",
            true,
            false,
        ),
        (
            "a new file in a folder behind a link",
            &[(".husky", "->hk"), ("hk/a", "1")],
            ("hk/pre-commit", "2"),
            ".husky/pre-commit",
            false,
            false,
        ),
        (
            "a chain of two",
            &[
                (".husky", "->one"),
                ("one", "->tools/husky"),
                ("tools/husky/pre-commit", "1"),
            ],
            ("tools/husky/pre-commit", "2"),
            ".husky/pre-commit",
            false,
            false,
        ),
        (
            "a chain of three",
            &[
                (".claude", "->one"),
                ("one", "->two"),
                ("two", "->three"),
                ("three/settings.json", "1"),
            ],
            ("three/settings.json", "2"),
            ".claude/settings.json",
            true,
            false,
        ),
        (
            "a link inside a link's folder",
            &[
                (".github/workflows", "->../ci/workflows"),
                ("ci/workflows/ci.yml", "1"),
            ],
            ("ci/workflows/ci.yml", "2"),
            ".github/workflows/ci.yml",
            false,
            false,
        ),
        (
            "a link on the way gets another end",
            &[
                (".husky", "->one"),
                ("one", "->a"),
                ("a/x", "1"),
                ("b/x", "2"),
            ],
            ("one", "->b"),
            ".husky",
            false,
            false,
        ),
        (
            "the same, hidden at the launch",
            &[
                (".claude", "->one"),
                ("one", "->a"),
                ("a/x", "1"),
                ("b/x", "2"),
            ],
            ("one", "->b"),
            ".claude",
            true,
            false,
        ),
        (
            "a link on the way is led out",
            &[(".github", "->one"), ("one", "->gh"), ("gh/a", "1")],
            ("one", "->/work/payload"),
            ".github",
            true,
            true,
        ),
        (
            "two links that only together lead out",
            &[(".github", "->a"), ("a/x", "1")],
            ("a/hooks", "->/work/payload"),
            ".github/hooks",
            true,
            true,
        ),
        (
            "another case",
            &[
                (".VSCode/Tasks.json", "->../tools/tasks.json"),
                ("tools/tasks.json", "1"),
            ],
            ("tools/tasks.json", "2"),
            ".VSCode/Tasks.json",
            false,
            false,
        ),
        (
            "another case, hidden at the launch",
            &[(".Claude", "->cl"), ("cl/Settings.json", "1")],
            ("cl/Settings.json", "2"),
            ".Claude/Settings.json",
            true,
            false,
        ),
        (
            "a name that is no text",
            &[(".husky", "->hk"), ("hk/\u{1}", "1")],
            ("hk/\u{1}", "2"),
            ".husky/\u{1}",
            false,
            false,
        ),
        (
            "a link whose name is no text",
            &[(".claude/\u{1}", "->../pay"), ("pay/x", "1")],
            ("pay/x", "2"),
            ".claude/\u{1}/x",
            true,
            false,
        ),
    ];
    rows.iter()
        .map(|(what, base, (path, new), place, hidden, out)| {
            let base = files(base);
            let mut tip = base.clone();
            tip.extend(files(&[(path, new)]));
            Behind {
                what,
                base,
                tip,
                path: named(path),
                place: named(place),
                hidden: *hidden,
                out: *out,
            }
        })
        .collect()
}

/// The bytes that git gives for a text with names of `name_of` in it.
fn raw(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for letter in text.chars() {
        match u32::from(letter).checked_sub(0x10_FF00) {
            Some(byte) => out.push(byte as u8),
            None => out.extend(letter.to_string().bytes()),
        }
    }
    out
}

fn oid(text: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{hash:040x}")
}

/// Git's answer about the two commits, or `None` for a question it does not know.
pub fn git(base: &Tree, tip: &Tree, args: &[&str], input: Option<&[u8]>) -> Option<Vec<u8>> {
    let has = |word: &str| args.contains(&word);
    let mut out = String::new();
    if has("ls-tree") {
        let tree = if has(TIP) { tip } else { base };
        if has("-t") {
            let folders: std::collections::BTreeSet<&str> = tree
                .keys()
                .flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at]))
                .collect();
            for folder in folders {
                out.push_str(&format!("040000 tree {}\t{folder}\0", oid(folder)));
            }
        }
        for (path, (mode, text)) in tree {
            if has("--name-only") {
                out.push_str(&format!("{path}\0"));
            } else {
                out.push_str(&format!("{mode} blob {}\t{path}\0", oid(text)));
            }
        }
    } else if has("cat-file") {
        let blob = |wanted: &str| {
            base.values()
                .chain(tip.values())
                .find(|(_, text)| oid(text) == wanted)
                .map(|(_, text)| text.clone())
        };
        if has("--batch") {
            for wanted in std::str::from_utf8(input?).ok()?.lines() {
                let text = blob(wanted)?;
                out.push_str(&format!("{wanted} blob {}\n{text}\n", text.len()));
            }
        } else {
            out = blob(args.last()?)?;
        }
    } else if has("diff") {
        let paths: std::collections::BTreeSet<&String> = base.keys().chain(tip.keys()).collect();
        for path in paths {
            let (old, new) = (base.get(path), tip.get(path));
            if old == new {
                continue;
            }
            let status = match (old, new) {
                (None, _) => "A",
                (_, None) => "D",
                (Some(old), Some(new)) if old.0 != new.0 => "T",
                _ => "M",
            };
            let side = |side: Option<&(&'static str, String)>| match side {
                Some((mode, text)) => (*mode, oid(text)),
                None => ("000000", "0".repeat(40)),
            };
            let (old, new) = (side(old), side(new));
            if has("--raw") {
                out.push_str(&format!(
                    ":{} {} {} {} {status}\0{path}\0",
                    old.0, new.0, old.1, new.1
                ));
            } else if has("--name-status") {
                out.push_str(&format!("{status}\0{path}\0"));
            } else {
                out.push_str(&format!("{path}\0"));
            }
        }
    } else {
        return None;
    }
    Some(raw(&out))
}

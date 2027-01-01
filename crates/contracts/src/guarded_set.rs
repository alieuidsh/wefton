//! The one question of every door that looks at a commit (the report, the delivery and merge, a
//! reviewer's repair): which paths does a program find at a guarded place? A path is one itself,
//! or a link at such a place leads to it, over any number of links. The launch asks the folder
//! on disk instead, because files that are in no commit count there too; it follows links with
//! the same `trace`.
//! 每道檢查共用的問題：在一個提交中，程式會在受保護的位置讀到哪些路徑？可能是路徑本身，
//! 也可能是該位置的連結所指向的檔案（可經過多個連結）。

use crate::project_autorun::{Kind, Tree};
use std::collections::{BTreeMap, BTreeSet};

/// Path to (mode, object) of every file of a commit.
pub type Entries = BTreeMap<String, (String, String)>;

/// Bytes that are no text stand as characters that no name uses, one each.
const RAW: u32 = 0x10_FF00;

/// The name of a path that git gives as bytes. Two names are equal only when their bytes are.
pub fn name_of(bytes: &[u8]) -> String {
    let raw = |bytes: &[u8]| -> String {
        let chars = bytes
            .iter()
            .map(|byte| char::from_u32(RAW + u32::from(*byte)));
        chars.flatten().collect()
    };
    let mut name = String::new();
    for chunk in bytes.utf8_chunks() {
        for letter in chunk.valid().chars() {
            if u32::from(letter) >= RAW {
                name.push_str(&raw(letter.to_string().as_bytes()));
            } else {
                name.push(letter);
            }
        }
        name.push_str(&raw(chunk.invalid()));
    }
    name
}

/// Read `git ls-tree -r -z`.
pub fn entries(raw: &[u8]) -> Entries {
    let mut found = Entries::new();
    for line in raw.split(|byte| *byte == 0) {
        let Some(tab) = line.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&line[..tab]);
        let mut meta = meta.split(' ');
        if let (Some(mode), Some(oid)) = (meta.next(), meta.nth(1)) {
            let name = name_of(&line[tab + 1..]);
            found.insert(name, (mode.to_owned(), oid.to_owned()));
        }
    }
    found
}

/// One commit, read like a folder.
pub struct Commit<'a> {
    pub entries: Entries,
    /// The content of an object.
    pub blob: &'a dyn Fn(&str) -> Option<Vec<u8>>,
}

impl Commit<'_> {
    fn content(&self, path: &str) -> Option<Vec<u8>> {
        let (_, oid) = self.entries.get(path)?;
        (self.blob)(oid)
    }

    pub fn is_link(&self, path: &str) -> bool {
        self.entries
            .get(path)
            .is_some_and(|(mode, _)| mode == "120000")
    }

    fn links(&self) -> BTreeSet<String> {
        let links = self
            .entries
            .iter()
            .filter(|(_, (mode, _))| mode == "120000");
        links.map(|(path, _)| path.clone()).collect()
    }
}

impl Tree for Commit<'_> {
    fn list(&mut self, folder: &str) -> Result<Vec<(String, Kind)>, String> {
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let names: BTreeSet<String> = self
            .entries
            .range(prefix.clone()..)
            .map_while(|(path, _)| path.strip_prefix(&prefix))
            .map(|rest| rest.split('/').next().unwrap_or(rest).to_owned())
            .collect();
        Ok(names
            .into_iter()
            .filter_map(|name| {
                let kind = self.kind(&format!("{prefix}{name}"))?;
                Some((name, kind))
            })
            .collect())
    }

    fn read(&mut self, file: &str, limit: usize) -> Option<Vec<u8>> {
        if self.kind(file)? != Kind::File {
            return None;
        }
        let mut bytes = self.content(file)?;
        bytes.truncate(limit);
        Some(bytes)
    }

    fn link_target(&mut self, link: &str) -> Option<String> {
        Some(name_of(&self.content(link)?))
    }

    fn kind(&mut self, path: &str) -> Option<Kind> {
        if let Some((mode, _)) = self.entries.get(path) {
            return Some(match mode.as_str() {
                "120000" => Kind::Link,
                "100644" | "100755" => Kind::File,
                _ => Kind::Other,
            });
        }
        let prefix = format!("{path}/");
        self.entries
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(found, _)| found.starts_with(&prefix))
            .then_some(Kind::Folder)
    }
}

const MAX_HOPS: usize = 40;
/// The most links that are followed in one commit; more is no answer, never a "nothing there".
const MAX_LINKS: usize = 20_000;
/// The most places at one folder that are looked through for one path.
const MAX_PLACES: usize = 200;
/// The most places that are named for one path.
const MAX_NAMED: usize = 8;

/// Follow the link at the real path `link`: the links on the way, itself first, and the real
/// path where it ends (`""` is the project root), when that is inside the project.
pub(crate) fn trace<T: Tree>(
    tree: &mut T,
    link: &str,
) -> (Vec<String>, Option<(String, Option<Kind>)>) {
    let mut passed = Vec::new();
    let mut done: Vec<String> = link.split('/').map(str::to_owned).collect();
    let mut todo: Vec<String> = done.pop().into_iter().collect();
    while let Some(next) = todo.pop() {
        match next.as_str() {
            "." | "" => continue,
            ".." => {
                if done.pop().is_none() {
                    return (passed, None);
                }
                continue;
            }
            _ => done.push(next),
        }
        let here = done.join("/");
        if tree.kind(&here) == Some(Kind::Link) {
            passed.push(here.clone());
            let target = tree.link_target(&here);
            let Some(target) = target.filter(|target| !target.starts_with('/')) else {
                return (passed, None);
            };
            if passed.len() > MAX_HOPS {
                return (passed, None);
            }
            done.pop();
            todo.extend(target.split('/').rev().map(str::to_owned));
        }
    }
    let end = done.join("/");
    let kind = if end.is_empty() {
        Some(Kind::Folder)
    } else {
        tree.kind(&end)
    };
    (passed, Some((end, kind)))
}

/// Which places count: a path, and whether a link stands there.
pub type Counts<'a> = &'a dyn Fn(&str, bool) -> bool;

/// The guarded paths of one commit.
pub struct GuardedSet<'a> {
    counts: Counts<'a>,
    /// Links on the way from a guarded place, itself first, with those places.
    links: BTreeMap<String, BTreeSet<String>>,
    /// Where they end, with those places. A folder stands for all in it.
    ends: BTreeMap<String, BTreeSet<String>>,
    /// The places whose link ends at a folder.
    folders: BTreeSet<String>,
    /// Links of guarded places that lead in a circle or out of the project.
    out: BTreeSet<String>,
    missing_target: bool,
}

/// The guarded paths of `commit`; `None` when it has too many links to follow.
pub fn guarded_set<'a>(commit: &mut Commit<'_>, counts: Counts<'a>) -> Option<GuardedSet<'a>> {
    let all = commit.links();
    let mut set = GuardedSet {
        counts,
        links: BTreeMap::new(),
        ends: BTreeMap::new(),
        folders: BTreeSet::new(),
        out: BTreeSet::new(),
        missing_target: false,
    };
    let mut remaining = MAX_LINKS;
    for root in all.iter().filter(|link| counts(link, true)) {
        // A cycle repeats a link on this branch. A sibling may reach the
        // same link under a different name, with different review rules.
        let mut branch = Vec::new();
        remaining = remaining.checked_sub(1)?;
        let mut todo = vec![(root.clone(), root, 0)];
        while let Some((place, link, depth)) = todo.pop() {
            branch.truncate(depth);
            branch.push(link);
            let (passed, end) = trace(commit, link);
            for link in passed {
                set.links.entry(link).or_default().insert(place.clone());
            }
            let Some((end, kind)) = end else {
                set.out.insert(place);
                continue;
            };
            set.missing_target |= kind.is_none();
            if kind == Some(Kind::Folder) {
                set.folders.insert(place.clone());
                let below = if end.is_empty() {
                    String::new()
                } else {
                    format!("{end}/")
                };
                let inside = all
                    .range(below.clone()..)
                    .take_while(|link| link.starts_with(&below));
                for link in inside {
                    if branch.contains(&link) {
                        continue;
                    }
                    let place = link
                        .strip_prefix(&below)
                        .map(|rest| format!("{place}/{rest}"))
                        .filter(|place| counts(place, true));
                    if let Some(place) = place {
                        // Bound pending work too, before expanding another folder.
                        if branch.len() >= MAX_HOPS {
                            return None;
                        }
                        remaining = remaining.checked_sub(1)?;
                        todo.push((place, link, branch.len()));
                    }
                }
            }
            // Also an end where nothing stands yet: what is put there is found at the place.
            set.ends.entry(end).or_default().insert(place);
        }
    }
    Some(set)
}

impl GuardedSet<'_> {
    /// A dangling link in Git may resolve on a case-insensitive checkout.
    pub fn has_missing_target(&self) -> bool {
        self.missing_target
    }

    /// The guarded places at which a program finds `path` through a link: `path` is a link on
    /// the way, the end of one, or lies in the folder at the end. A place can come twice.
    pub fn places<'s>(&'s self, path: &'s str) -> impl Iterator<Item = String> + 's {
        let way = self.links.get(path).into_iter().flatten().cloned();
        let above = path
            .match_indices('/')
            .map(|(at, _)| (&path[..at], &path[at + 1..]));
        let ends = [(path, ""), ("", path)].into_iter().chain(above);
        way.chain(ends.flat_map(move |(folder, rest)| {
            let places = self.ends.get(folder).into_iter().flatten();
            places.filter_map(move |place| {
                if rest.is_empty() {
                    return Some(place.clone());
                }
                let name = format!("{place}/{rest}");
                (self.counts)(&name, false).then_some(name)
            })
        }))
        .filter(move |place| place != path)
    }

    /// Some of the `places`, for a message: a commit can hold any number of links to one folder.
    pub fn read_as(&self, path: &str) -> BTreeSet<String> {
        match self.crowded(path) {
            Some(place) => BTreeSet::from([place.clone()]),
            None => self.places(path).take(MAX_NAMED).collect(),
        }
    }

    /// The first place of a folder above `path` that has too many to look through: the path
    /// counts for it.
    fn crowded(&self, path: &str) -> Option<&String> {
        let above = path.match_indices('/').map(|(at, _)| &path[..at]);
        let mut ends = ["", path].into_iter().chain(above);
        ends.find_map(|folder| {
            self.ends
                .get(folder)
                .filter(|places| places.len() > MAX_PLACES)
        })?
        .first()
    }

    /// Whether enumerating every guarded place for this path exceeds the
    /// per-path limit used by the other guarded-set queries.
    pub fn is_crowded(&self, path: &str) -> bool {
        self.crowded(path).is_some()
    }

    /// Whether the path is guarded: a place itself (a link there, with `link`), or behind one.
    pub fn contains(&self, path: &str, link: bool) -> bool {
        (self.counts)(path, link)
            || self.crowded(path).is_some()
            || self.places(path).next().is_some()
    }

    /// Whether the link at `place` ends at a folder.
    pub fn is_folder(&self, place: &str) -> bool {
        self.folders.contains(place)
    }

    /// Whether a link of a guarded place leads over the link at `path`, or stands there.
    pub fn is_on_the_way(&self, path: &str) -> bool {
        self.links.contains_key(path)
    }

    /// The links on the way and the ends of the link at `place`.
    pub fn of<'s>(&'s self, place: &'s str) -> impl Iterator<Item = &'s String> {
        let both = self.links.iter().chain(&self.ends);
        both.filter(move |(_, of)| of.contains(place))
            .map(|(path, _)| path)
    }

    /// Links of guarded places that lead in a circle or out of the project.
    pub fn out(&self) -> impl Iterator<Item = &String> {
        self.out.iter()
    }
}

#[cfg(test)]
#[path = "guarded_set_tests.rs"]
mod tests;

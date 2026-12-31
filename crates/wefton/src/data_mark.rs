//! Proof that wefton made a data folder, written at the moment it makes one. Nothing inside a
//! folder without this proof is ever removed by wefton.

use std::path::{Path, PathBuf};

pub const MARK: &str = ".wefton-made";
/// The data-folder layout this wefton makes: the mark's first line is
/// `wefton-data <n>`. A mark with a number this wefton does not know proves nothing.
pub const LAYOUT_FORMAT: u64 = 1;
const HEAD: &str = "wefton-data 1\n";

/// The `(layout, path)` lines of a mark, or `None` for a text that is not one. Both
/// lines are strict: canonical digits for the layout, trailing newline included.
fn parse_mark(text: &str) -> Option<(u64, &str)> {
    let (head, path) = text.split_once('\n')?;
    let number = head.strip_prefix("wefton-data ")?;
    let layout: u64 = number.parse().ok()?;
    // Canonical digits only: no plus, no leading zeros, no empty.
    if number != layout.to_string() {
        return None;
    }
    let path = path.strip_suffix('\n')?;
    Some((layout, path))
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Why nothing may ever be removed from a data folder at this place, in English and
/// Traditional Chinese.
pub fn unsafe_place(data: &Path, home: &Path) -> Option<(&'static str, &'static str)> {
    let data = real(data);
    if data.parent().is_none() {
        return Some(("it is the root folder", "它是根目錄"));
    }
    if !home.as_os_str().is_empty() {
        let home = real(home);
        if data == home {
            return Some(("it is the home folder", "它是家目錄"));
        }
        if home.starts_with(&data) {
            return Some(("the home folder is inside it", "家目錄在它裡面"));
        }
    }
    if std::fs::symlink_metadata(data.join(".git")).is_ok() {
        return Some((
            "it is a Git repository or a project",
            "它是 Git 儲存庫或專案",
        ));
    }
    None
}

/// Why a new installation must not use this folder, in both languages. A folder wefton
/// already uses goes on working.
pub fn refused_for_new(data: &Path, home: &Path) -> Option<(&'static str, &'static str)> {
    let used = ["context.json", "sandbox.json", "wefton.db"]
        .iter()
        .any(|name| data.join(name).is_file());
    let why = unsafe_place(data, home)?;
    // A repository may hold a data folder that was chosen on purpose; the root and the home
    // never do.
    (!used && why.0 != "it is a Git repository or a project").then_some(why)
}

/// Whether the folder is not there yet or holds nothing: what wefton puts in it now is its own.
pub fn is_fresh(data: &Path) -> bool {
    match std::fs::read_dir(data) {
        // The install record of install.sh may already be there: `~/.local/share/wefton`.
        Ok(entries) => entries
            .into_iter()
            .all(|entry| entry.is_ok_and(|entry| entry.file_name() == "installed")),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Call after a command that ran on a folder which `is_fresh` before it.
pub fn mark_if_made(data: &Path, home: &Path) {
    if data.as_os_str().is_empty()
        || !data.is_dir()
        || is_fresh(data)
        || unsafe_place(data, home).is_some()
    {
        return;
    }
    let text = format!("{HEAD}{}\n", real(data).display());
    if wefton_foundation::redact::scrub_bytes(text.as_bytes()) != text.as_bytes() {
        return;
    }
    // Without the mark the folder only stays unproven, and nothing of it is ever removed.
    let _ = wefton_foundation::durable::create(&data.join(MARK), text.as_bytes());
}

/// Whether this very folder carries wefton's mark, written by the current user: the
/// layout number must be one this wefton knows and the path line must name this
/// folder. A mark carried elsewhere proves nothing, like a hand-made one; a layout
/// from a newer wefton proves nothing either, until this wefton learns it.
pub fn is_made_by_wefton(data: &Path) -> bool {
    let mark = data.join(MARK);
    let Ok(meta) = std::fs::symlink_metadata(&mark) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let owner = std::fs::metadata(data).map(|dir| dir.uid());
        if owner.ok() != Some(meta.uid()) {
            return false;
        }
    }
    meta.is_file()
        && std::fs::read_to_string(&mark).is_ok_and(|text| {
            parse_mark(&text).is_some_and(|(layout, path)| {
                (1..=LAYOUT_FORMAT).contains(&layout) && Path::new(path) == real(data)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(MARK), text).unwrap();
    }

    #[test]
    fn unknown_layout_or_garbage_proves_nothing() {
        let root = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("future", "wefton-data 2\n/x\n"),
            ("zero", "wefton-data 0\n/x\n"),
            ("padded", "wefton-data 01\n/x\n"),
            ("plus", "wefton-data +1\n/x\n"),
            ("empty", "wefton-data \n/x\n"),
            ("garbage", "hello\n"),
            ("one-line", "wefton-data 1"),
            ("no-head", "/x\n"),
            ("no-trailing-newline", "wefton-data 1\n/x"),
        ] {
            let dir = root.path().join(name);
            marked(&dir, text);
            assert!(!is_made_by_wefton(&dir), "{name}");
        }
        // The known layout with this folder's path still proves.
        let dir = root.path().join("known");
        marked(&dir, "placeholder\n");
        marked(&dir, &format!("wefton-data 1\n{}\n", real(&dir).display()));
        assert!(is_made_by_wefton(&dir));
    }
}

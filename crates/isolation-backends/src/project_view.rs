//! What of the project folder is hidden from an agent, read from the folder on the host just
//! before the launch, and the person's one notice about it.
//! 啟動前直接從主機上的專案資料夾判定要對代理隱藏的內容，並告知使用者一次。

use sha2::Digest;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use wefton_contracts::project_autorun::{self as rule, Hidden, Kind, Refusal, Tree};

/// The project folder, read through opened folders: no call follows a link.
struct Folder {
    root: File,
    tracked: BTreeSet<Vec<u8>>,
    /// The last opened parent folder: siblings share it, so the walk opens
    /// each folder once instead of every file's whole ancestry. One entry
    /// only, turned over by every folder step, so a concurrent rename can
    /// mislead it for siblings at most, never for long.
    open: Option<(String, File)>,
}

/// The paths committed in the project's history, `/`-separated and relative
/// like the walk's: the same `HEAD` set the host scan shares, never the
/// mutable index. One listing; anything else (no git, no repo, no commit
/// yet, unreadable) means no history, so every file gets the content look.
fn tracked_files(root: &Path) -> BTreeSet<Vec<u8>> {
    crate::seat_marks::committed(root)
}

fn open_at(folder: &File, name: &str, flags: i32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(flags | libc::O_NOFOLLOW)
        .open(format!("/proc/self/fd/{}/{name}", folder.as_raw_fd()))
}

/// Nothing there, or nothing this account (and so the sandbox) can read.
fn unseen(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
    )
}

impl Folder {
    fn open(root: &Path) -> io::Result<Self> {
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(root)?;
        let tracked = tracked_files(root);
        Ok(Self {
            root: opened,
            tracked,
            open: None,
        })
    }

    /// The opened folder at `path`, borrowed from the one-entry cache:
    /// siblings share it, so the walk opens each folder once instead of
    /// every file's whole ancestry.
    fn folder(&mut self, path: &str) -> io::Result<&File> {
        if !self.open.as_ref().is_some_and(|(open, _)| open == path) {
            let handle = path
                .split('/')
                .filter(|part| !part.is_empty())
                .try_fold(self.root.try_clone()?, |folder, part| {
                    open_at(&folder, part, libc::O_DIRECTORY)
                })?;
            self.open = Some((path.to_owned(), handle));
        }
        Ok(&self.open.as_ref().expect("just stored").1)
    }

    /// The opened parent of `path` and its last part.
    fn parent<'a>(&mut self, path: &'a str) -> Option<(File, &'a str)> {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        Some((self.folder(parent).ok()?.try_clone().ok()?, name))
    }

    /// The cached parent folder of `file`'s folder, borrowed, and the
    /// name: the hot look below must not duplicate the handle per file.
    fn parent_file<'a, 'b>(&'a mut self, file: &'b str) -> Option<(&'a File, &'b str)> {
        let (parent, name) = file.rsplit_once('/').unwrap_or(("", file));
        Some((self.folder(parent).ok()?, name))
    }
}

impl Tree for Folder {
    fn list(&mut self, folder: &str) -> Result<Vec<(String, Kind)>, String> {
        let opened = match self.folder(folder) {
            Ok(opened) => opened,
            Err(error) if unseen(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let entries = match fs::read_dir(format!("/proc/self/fd/{}", opened.as_raw_fd())) {
            Ok(entries) => entries,
            Err(error) if unseen(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) if unseen(&error) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let kind = if kind.is_symlink() {
                Kind::Link
            } else if kind.is_dir() {
                Kind::Folder
            } else if kind.is_file() {
                Kind::File
            } else {
                Kind::Other
            };
            match entry.file_name().into_string() {
                Ok(name) => found.push((name, kind)),
                // Such a name is no settings name; where it could matter the start stops.
                Err(_) if kind != Kind::Folder && !rule::is_protected(folder) => {}
                Err(name) => return Err(format!("a name is not Unicode: {name:?}")),
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    fn read(&mut self, file: &str, limit: usize) -> Option<Vec<u8>> {
        let (parent, name) = self.parent(file)?;
        let file = open_at(&parent, name, libc::O_NONBLOCK).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(limit as u64).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    fn link_target(&mut self, link: &str) -> Option<String> {
        let (parent, name) = self.parent(link)?;
        fs::read_link(format!("/proc/self/fd/{}/{name}", parent.as_raw_fd()))
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }

    fn kind(&mut self, path: &str) -> Option<Kind> {
        let (parent, name) = self.parent(path)?;
        let meta =
            fs::symlink_metadata(format!("/proc/self/fd/{}/{name}", parent.as_raw_fd())).ok()?;
        Some(if meta.file_type().is_symlink() {
            Kind::Link
        } else if meta.is_dir() {
            Kind::Folder
        } else if meta.is_file() {
            Kind::File
        } else {
            Kind::Other
        })
    }

    fn tracked(&mut self, path: &str) -> Option<bool> {
        Some(self.tracked.contains(path.as_bytes()))
    }

    fn size(&mut self, file: &str) -> Option<u64> {
        let (parent, name) = self.parent(file)?;
        let meta =
            fs::symlink_metadata(format!("/proc/self/fd/{}/{name}", parent.as_raw_fd())).ok()?;
        meta.is_file().then_some(meta.len())
    }

    fn content_is_key(&mut self, file: &str) -> Option<bool> {
        use crate::content_seen::{ContentSeen, remember, remembered};
        use rule::{PRIVATE_KEY_CONTENT_HEAD_BYTES, PRIVATE_KEY_CONTENT_MAX_BYTES};
        use rustix::fd::AsFd;
        use rustix::fs::{AtFlags, FileType, Mode, OFlags};
        let is_file = |mode: u32| FileType::from_raw_mode(mode as _) == FileType::RegularFile;
        let (parent, name) = self.parent_file(file)?;
        // The stat first, relative to the open parent, no path built: no
        // open at all when the shared verdict still stands.
        let meta = rustix::fs::statat(parent.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        let len = u64::try_from(meta.st_size).ok()?;
        if !is_file(meta.st_mode) || len > PRIVATE_KEY_CONTENT_MAX_BYTES {
            return Some(false);
        }
        let seen = ContentSeen::of_raw(
            meta.st_dev,
            meta.st_ino,
            len,
            meta.st_mtime,
            meta.st_mtime_nsec as i64,
        );
        if let Some(found) = remembered(&seen) {
            return Some(found);
        }
        // One open: the handle must still be the file the stat saw.
        let mut opened: File = rustix::fs::openat(
            parent.as_fd(),
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .ok()?
        .into();
        let fresh = rustix::fs::fstat(opened.as_fd()).ok()?;
        if !is_file(fresh.st_mode) || fresh.st_dev != meta.st_dev || fresh.st_ino != meta.st_ino {
            return None;
        }
        // One head read into a stack buffer, no heap: the same shape as
        // the host scan's look, so both scans key the same bytes.
        let mut head = [0_u8; PRIVATE_KEY_CONTENT_HEAD_BYTES];
        let mut got = 0;
        while got < PRIVATE_KEY_CONTENT_HEAD_BYTES {
            match opened.read(&mut head[got..]).ok()? {
                0 => break,
                count => got += count,
            }
        }
        let found = rule::private_key_header(&head[..got]);
        remember(seen, found);
        Some(found)
    }
}

/// What of the folder `root` is hidden from an agent.
pub fn hidden(root: &Path) -> Result<Vec<Hidden>, Refusal> {
    let mut folder = match Folder::open(root) {
        Ok(folder) => folder,
        // No folder, so nothing to hide; the sandbox cannot be started on it either.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Refusal::Unreadable(error.to_string())),
    };
    rule::hidden(&mut folder)
}

/// The one line for a project that must not be started.
pub fn refusal_line(refusal: &Refusal) -> String {
    let (code, path) = refusal.code();
    format!(
        "wefton: {}",
        rule::refusal_text(code, Some(path), None).unwrap_or_default()
    )
}

/// A part of a name that programs would not open as it stands: they use lower case, and
/// `SKILL.md` or what the table says. Other instruction files are opened by the name the
/// folder lists.
fn odd_spelling(part: &str) -> bool {
    let lower = part.to_lowercase();
    if lower == "skill.md" {
        return part != "SKILL.md";
    }
    part != lower && !lower.ends_with(".md") && !lower.ends_with(".mdc")
}

/// The hidden place that stops a turn whose folder is on a Windows drive: the drive ignores
/// letter case and a mount covers one spelling, so a hidden name must stand there as programs
/// open it.
pub fn drive_refusal<'a>(work: &Path, found: &'a [Hidden]) -> Option<&'a str> {
    let drives = crate::wsl::host_windows_drives();
    crate::wsl::resolved_drive_path(work, &drives)?;
    let odd = found.iter().find(|hidden| {
        hidden.path.split('/').any(odd_spelling)
            || rule::settings_spelled(&hidden.path) == Some(false)
    })?;
    Some(&odd.path)
}

/// The most paths the notice names.
const SHOWN: usize = 40;

/// The notice about what is hidden, in both languages; `None` when nothing is.
pub fn notice(found: &[Hidden]) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let mut text = String::from(
        "wefton: hidden from agents, because a command-line program would load these by itself / 以下內容對代理隱藏，因為命令列程式會自行載入：\n",
    );
    for hidden in found.iter().take(SHOWN) {
        let path = wefton_foundation::redact::scrub_secrets(
            &hidden.path,
            &wefton_foundation::redact::held_value_registry(),
        );
        let slash = if hidden.folder { "/" } else { "" };
        text.push_str(&format!(
            "  {}{slash}: {} / {}\n",
            path.escape_debug(),
            hidden.reason.en,
            hidden.reason.zh
        ));
    }
    if found.len() > SHOWN {
        let more = found.len() - SHOWN;
        text.push_str(&format!("  and {more} more / 另有 {more} 項\n"));
    }
    text.push_str(
        "Hooks and plugins of a project are not run by wefton's agents in this release. A tool server is given to wefton itself: `wefton mcp-server propose`, then `wefton mcp-server decide <id>`. `wefton doctor` shows this list.\n本版的 wefton 代理不執行專案的掛鉤與外掛。工具伺服器請交給 wefton：`wefton mcp-server propose`，再 `wefton mcp-server decide <id>`。`wefton doctor` 可查看這份清單。",
    );
    Some(text)
}

/// The notice, once per project and per change of the list.
pub fn notice_once(data_dir: &Path, project: &str, found: &[Hidden]) -> Option<String> {
    let name = hex(project.as_bytes());
    let record = data_dir.join("project-masks").join(name);
    let list: String = found
        .iter()
        .map(|hidden| format!("{}\t{}\n", hidden.path, hidden.reason.en))
        .collect();
    let list = hex(list.as_bytes());
    if fs::read_to_string(&record).is_ok_and(|told| told == list) {
        return None;
    }
    // A record that cannot be written only means the person is told again.
    let _ =
        fs::create_dir_all(data_dir.join("project-masks")).and_then(|()| fs::write(&record, &list));
    notice(found)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
#[path = "project_view_tests.rs"]
mod tests;

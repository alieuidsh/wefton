//! A commit written into a review copy from its own tree and blobs: `ls-tree` says what
//! it holds, `cat-file` gives the bytes as they are stored. No attribute, filter,
//! line-ending rule or replace ref has a say, and every file is named again as it is
//! written, so that "the copy is the commit" is checked, not believed. What limits it
//! is room on the disk, asked before the start.
//! 審查副本直接由提交的樹與 blob 寫出：不經屬性、過濾器、換行規則或 replace ref；
//! 寫入時重算每個檔案的物件名稱加以核對。限制只有磁碟空間，開始前先量。

use super::*;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use wefton_contracts::review_wait::HiddenKind;
use wefton_execution_ports::process::{GitInput, GitReader};

/// Files of one commit that a review copy takes.
const MAX_COMMIT_FILES: u64 = 500_000;
/// Left free on the data disk for everything else.
pub(crate) const FREE_RESERVE: u64 = 1024 * 1024 * 1024;
/// Disk a file takes beyond its content, roughly.
const PER_FILE: u64 = 4096;
/// The longest target a link can have.
const MAX_LINK_BYTES: u64 = 4096;
/// A tree record includes a path and its fixed-size Git metadata.
const MAX_TREE_RECORD_BYTES: usize = 64 * 1024;
/// Past the files: the manifest and the descriptor, written after the copy.
const AFTER_COPY_BYTES: u64 = super::super::base_manifest::MANIFEST_MAX_BYTES as u64 + 65536;

/// Disk bytes live copies promised themselves, per data folder. The check and
/// the promise happen under one lock, so that two copies starting together do
/// not both spend the same free space. The promise is given back when the copy
/// ends or fails, and dies with the process like the copy itself.
static RESERVED: OnceLock<Mutex<BTreeMap<PathBuf, u64>>> = OnceLock::new();

fn locked() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, u64>> {
    RESERVED
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// A promise of disk bytes, given back when the copy ends or fails.
#[derive(Debug)]
pub(crate) struct Reservation {
    dir: Option<PathBuf>,
    bytes: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let Some(dir) = self.dir.take() else {
            return;
        };
        let mut held = locked();
        let left = held
            .get(&dir)
            .copied()
            .unwrap_or(0)
            .saturating_sub(self.bytes);
        if left == 0 {
            held.remove(&dir);
        } else {
            held.insert(dir, left);
        }
    }
}

/// Runs a git command in the repository of the commit: its input, if any, and who
/// reads its output.
pub(crate) type Git<'a> = dyn FnMut(&[&str], Option<&mut GitInput<'_>>, &mut GitReader<'_>) -> Result<(), WeftonError>
    + 'a;

pub(crate) struct Commit<'a> {
    pub oid: &'a str,
    pub data_dir: &'a Path,
    /// The repository's folder, for links that name it by its full path.
    pub source: &'a Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    File,
    Executable,
    Link,
    Submodule,
}

struct Item {
    mode: Mode,
    oid: String,
    size: u64,
    path: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CommitSize {
    files: u64,
    bytes: u64,
}

pub(super) fn copy_commit(
    fs: &dyn FilesystemPort,
    git: &mut Git<'_>,
    commit: &Commit<'_>,
    destination: (&Path, &EntryIdentity),
    max_bytes: u64,
    instructions: Option<&BaseInstructions>,
    for_checks: bool,
) -> Result<(u64, Vec<String>, WithheldPaths, Reservation), WeftonError> {
    let items = list(git, commit.oid)?;
    let size = CommitSize {
        files: items.len() as u64,
        // A link's blob is its target, not content of a file.
        bytes: items
            .iter()
            .filter(|item| item.mode != Mode::Link)
            .fold(0_u64, |sum, item| sum.saturating_add(item.size)),
    };
    let free = super::super::copy_free_space(fs, commit.data_dir)?;
    let reservation = reserve(commit.data_dir, size, max_bytes, free)?;
    let boundary = acquire_directory(fs, destination.0)?;
    if &boundary.identity() != destination.1 {
        boundary.close()?;
        return Err(changed_source());
    }
    let disk = super::super::CopyDisk {
        fs,
        dir: commit.data_dir,
    };
    // Protected files never enter the review copy: the reviewer reads
    // the copy, so the one door is asked here too. A check copy instead
    // shows what the worker's place shows: what the worker reads stands
    // with its content, what the red list hides stands by name with an
    // empty file, the way a masked file reads. A link to hidden content
    // cannot stand and is omitted.
    let default_guard;
    let (engine, root) = match instructions.and_then(|base| base.guard.as_ref()) {
        Some((engine, path)) => (engine, path.as_path()),
        None => {
            default_guard = crate::review_assign::instruction_files::policy_for(commit.data_dir)?;
            (&default_guard, commit.source)
        }
    };
    let canon_source = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let reason_of = |path: &str| {
        crate::review_assign::changed_files::protected_reason(engine, root, &canon_source, path)
    };
    let export = instructions.is_some_and(|files| files.whole);
    let mut export_dirs = BTreeSet::new();
    let mut allowed = Vec::new();
    let mut holders = Vec::new();
    let mut withheld = Vec::new();
    // The built-in catalogue alone, for the true kind of each red-listed
    // path below: judged again where the own list is absent.
    let catalogue = wefton_code_index::exclusions::ExclusionEngine::compile(
        &wefton_code_index::exclusions::ExclusionConfig {
            data_dir: Some(commit.data_dir.to_path_buf()),
            catalogue_only: true,
            ..Default::default()
        },
    )?;
    for item in items {
        if for_checks {
            match engine.red_verdict(root, &canon_source, &item.path) {
                None => allowed.push(item),
                Some(_) => {
                    withheld.push((item.path.clone(), None));
                    if matches!(item.mode, Mode::File | Mode::Executable) {
                        holders.push(item.path);
                    }
                }
            }
            continue;
        }
        if reason_of(&item.path).is_none() {
            allowed.push(item);
            continue;
        }
        let red = engine
            .red_verdict(root, &canon_source, &item.path)
            .is_some();
        let builtin = red
            && catalogue
                .red_verdict(root, &canon_source, &item.path)
                .is_some();
        let kind = if !red {
            HiddenKind::SecretName
        } else if builtin {
            HiddenKind::BuiltInRule
        } else {
            HiddenKind::OwnRule
        };
        withheld.push((item.path.clone(), Some(kind)));
        if item.mode == Mode::Link && export {
            // The tool server must refuse a protected link. Removing it
            // silently would hide its kind from the mounted-folder check.
            boundary.close()?;
            return Err(name_refused(
                &shown(item.path.as_bytes()),
                "is a link at a protected name",
                "受保護的檔案是連結",
            ));
        } else if export && let Some((parent, _)) = item.path.rsplit_once('/') {
            // The tool server's public directory stays visible even when
            // the only file in it was withheld before reading the blob.
            export_dirs.insert(parent.to_owned());
        }
    }
    export_dirs.retain(|path| reason_of(path).is_none());
    let written = write_tree(
        boundary.as_ref(),
        git,
        commit.source,
        (&allowed, &export_dirs),
        max_bytes,
        instructions,
        &disk,
    );
    if for_checks {
        // Read-only and empty, never executable: a plain copy cannot bind
        // the worker's read-only null cover, but a file no check can write
        // still reads back nothing.
        for path in &holders {
            if let Some(parent) = Path::new(path)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                ensure_contained_directory(boundary.as_ref(), parent)
                    .map_err(|error| disk.path_error(parent, error))?;
            }
            boundary
                .create_file(Path::new(path), b"", 0o400)
                .map_err(|error| disk.write_error(Path::new(path), error))?;
        }
    }
    let closed = boundary.close();
    let (copied, skipped) = written?;
    closed?;
    Ok((copied, skipped, withheld, reservation))
}

fn shown(name: &[u8]) -> String {
    String::from_utf8_lossy(name).escape_debug().to_string()
}

fn name_refused(name: &str, why: &str, why_zh: &str) -> WeftonError {
    fail(
        ErrorCode::IntegrityFailure,
        format!(
            "Review copy refused: the commit holds \"{name}\", which {why}. Rename or remove it in a new commit / 審查副本無法建立：提交中的「{name}」{why_zh}。請在新的提交中改名或移除"
        ),
        vec![("reason".to_string(), s("review_copy_name_refused"))],
    )
}

fn not_the_commit(what: &str) -> WeftonError {
    fail(
        ErrorCode::IntegrityFailure,
        format!(
            "Review copy refused: the copy would not be the commit ({what}). Check the repository with `git fsck` / 審查副本無法建立：副本與提交不一致（{what}）。請以 `git fsck` 檢查儲存庫"
        ),
        vec![("reason".to_string(), s("review_copy_not_the_commit"))],
    )
}

/// Every entry of the commit, each with a name the copy can hold.
fn list(git: &mut Git<'_>, commit: &str) -> Result<Vec<Item>, WeftonError> {
    if !super::super::instructions::valid_oid(commit) {
        return Err(archive_invalid());
    }
    let mut items = Vec::new();
    git(
        &["ls-tree", "-r", "-z", "-l", "--full-tree", commit],
        None,
        &mut |out| {
            let mut records = std::io::BufReader::new(out);
            let mut record = Vec::new();
            loop {
                record.clear();
                let count = Read::take(&mut records, MAX_TREE_RECORD_BYTES as u64 + 1)
                    .read_until(0, &mut record)
                    .map_err(|_| archive_invalid())?;
                if count == 0 {
                    return Ok(());
                }
                if record.len() > MAX_TREE_RECORD_BYTES || record.pop() != Some(0) {
                    return Err(archive_invalid());
                }
                items.push(item(&record)?);
                if items.len() as u64 > MAX_COMMIT_FILES {
                    return Err(too_many_files(MAX_COMMIT_FILES));
                }
            }
        },
    )?;
    Ok(items)
}

/// One record: "<mode> <type> <object> <size>\t<path>".
fn item(record: &[u8]) -> Result<Item, WeftonError> {
    let tab = record
        .iter()
        .position(|byte| *byte == b'\t')
        .ok_or_else(archive_invalid)?;
    let (header, name) = (&record[..tab], &record[tab + 1..]);
    let header = std::str::from_utf8(header).map_err(|_| archive_invalid())?;
    let mut words = header.split_ascii_whitespace();
    let (Some(mode), Some(_), Some(oid), Some(size)) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(archive_invalid());
    };
    let mode = match mode {
        "100644" => Mode::File,
        "100755" => Mode::Executable,
        "120000" => Mode::Link,
        "160000" => Mode::Submodule,
        other => {
            return Err(name_refused(
                &shown(name),
                &format!("has the file mode {other}, which a review copy does not know"),
                &format!("的檔案模式 {other} 無法辨識"),
            ));
        }
    };
    let path = archive_tree::tar_relative(name)
        .filter(|path| path.as_bytes() == name)
        .ok_or_else(|| {
            // Windows alone forbids a backslash or a colon in a name.
            let windows_bit = if cfg!(windows) {
                ", a backslash or colon"
            } else {
                ""
            };
            let windows_bit_zh = if cfg!(windows) { "、含反斜線或冒號" } else { "" };
            name_refused(
                &shown(name),
                &format!(
                    "is not a name a copy can hold (outside the folder, `.git`{windows_bit}, or bytes that are not UTF-8)"
                ),
                &format!("不是副本能使用的名稱（超出資料夾、`.git`{windows_bit_zh}，或非 UTF-8）"),
            )
        })?;
    if !valid_commit(oid) {
        return Err(archive_invalid());
    }
    let size = if mode == Mode::Submodule {
        0
    } else {
        size.parse().map_err(|_| archive_invalid())?
    };
    Ok(Item {
        mode,
        oid: oid.to_string(),
        size,
        path,
    })
}

/// What the commit holds besides file content, kept while the blobs are read.
#[derive(Default)]
struct Written {
    files: BTreeSet<String>,
    dirs: BTreeSet<String>,
    links: Vec<(String, String)>,
    entries: usize,
    bytes: u64,
}

fn write_tree(
    destination: &dyn FilesystemBoundary,
    git: &mut Git<'_>,
    source: &Path,
    (items, export_dirs): (&[Item], &BTreeSet<String>),
    max_bytes: u64,
    instructions: Option<&BaseInstructions>,
    disk: &super::super::CopyDisk,
) -> Result<(u64, Vec<String>), WeftonError> {
    let mut written = Written::default();
    let mut wanted = Vec::new();
    let mut left_out = 0_usize;
    for item in items {
        // The reviewer gets the base's instruction files, not the worker's.
        if instructions.is_some_and(|base| base.omit(&item.path, item.mode == Mode::Link)) {
            left_out += 1;
            continue;
        }
        let mut parent = parent_of(&item.path);
        while !parent.is_empty() && written.dirs.insert(parent.clone()) {
            parent = parent_of(&parent);
        }
        if item.mode == Mode::Submodule {
            written.dirs.insert(item.path.clone());
            ensure_contained_directory(destination, Path::new(&item.path))
                .map_err(|error| disk.path_error(Path::new(&item.path), error))?;
            written.entries += 1;
        } else {
            wanted.push(item);
        }
    }
    if !wanted.is_empty() {
        let mut request = Vec::new();
        for item in &wanted {
            request.extend_from_slice(item.oid.as_bytes());
            request.push(b'\n');
        }
        let mut input = request.as_slice();
        git(
            &["cat-file", "--batch", "--buffer"],
            Some(&mut input),
            &mut |out| {
                let mut blobs = std::io::BufReader::with_capacity(64 * 1024, out);
                let mut made = BTreeSet::new();
                for item in &wanted {
                    write_item(
                        destination,
                        &mut blobs,
                        item,
                        max_bytes,
                        &mut made,
                        &mut written,
                        disk,
                    )?;
                }
                let mut rest = [0_u8; 1];
                match blobs.read(&mut rest) {
                    Ok(0) => Ok(()),
                    _ => Err(not_the_commit("git gave more than was asked")),
                }
            },
        )?;
    }
    if written.entries + left_out != items.len() {
        return Err(not_the_commit("entries are missing"));
    }
    let mut copied = written.bytes;
    if let Some(base) = instructions {
        for path in base.directories().chain(export_dirs) {
            ensure_contained_directory(destination, Path::new(path))
                .map_err(|error| disk.path_error(Path::new(path), error))?;
            written.dirs.insert(path.clone());
        }
        copied = base.install(destination, copied, max_bytes, disk)?;
    }
    let skipped = make_links(destination, source, &written, instructions, disk)?;
    Ok((copied, skipped))
}

/// The next blob of the answer, written as the entry it belongs to.
fn write_item(
    destination: &dyn FilesystemBoundary,
    blobs: &mut dyn BufRead,
    item: &Item,
    max_bytes: u64,
    made: &mut BTreeSet<String>,
    written: &mut Written,
    disk: &super::super::CopyDisk,
) -> Result<(), WeftonError> {
    let expected = format!("{} blob {}\n", item.oid, item.size);
    let mut header = Vec::new();
    Read::take(&mut *blobs, expected.len() as u64 + 1)
        .read_until(b'\n', &mut header)
        .map_err(|_| archive_invalid())?;
    if header != expected.as_bytes() {
        return Err(not_the_commit(&format!(
            "git has no such content for \"{}\"",
            item.path.escape_debug()
        )));
    }
    let counted = if item.mode == Mode::Link {
        0
    } else {
        item.size
    };
    written.bytes = written
        .bytes
        .checked_add(counted)
        .filter(|bytes| *bytes <= max_bytes)
        .ok_or_else(|| too_large(max_bytes, written.bytes.saturating_add(counted)))?;
    let mut content = Read::take(&mut *blobs, item.size);
    let mut named = object_id::Naming::new(&mut content, &item.oid, item.size);
    if item.mode == Mode::Link {
        if item.size > MAX_LINK_BYTES {
            return Err(name_refused(
                &item.path.escape_debug().to_string(),
                "is a link with a target longer than a link can have",
                "是目標過長的連結",
            ));
        }
        let mut target = Vec::new();
        named
            .read_to_end(&mut target)
            .map_err(|_| archive_invalid())?;
        check(item, target.len() as u64, named.id())?;
        let target = String::from_utf8(target).map_err(|_| {
            name_refused(
                &item.path.escape_debug().to_string(),
                "is a link to a name that is not UTF-8",
                "是指向非 UTF-8 名稱的連結",
            )
        })?;
        written.links.push((item.path.clone(), target));
    } else {
        let parent = parent_of(&item.path);
        if !parent.is_empty() && made.insert(parent.clone()) {
            ensure_contained_directory(destination, Path::new(&parent))
                .map_err(|error| disk.path_error(Path::new(&parent), error))?;
        }
        let permissions = if item.mode == Mode::Executable {
            0o700
        } else {
            0o600
        };
        // Exclusive: two names that are one on this file system are refused here.
        let (_, length) = destination
            .create_file_from(Path::new(&item.path), &mut named, permissions)
            .map_err(|error| disk.write_error(Path::new(&item.path), error))?;
        check(item, length, named.id())?;
        written.files.insert(item.path.clone());
    }
    let mut end = [0_u8; 1];
    blobs.read_exact(&mut end).map_err(|_| archive_invalid())?;
    if end != *b"\n" {
        return Err(archive_invalid());
    }
    written.entries += 1;
    Ok(())
}

fn check(item: &Item, length: u64, named: String) -> Result<(), WeftonError> {
    if length == item.size && named == item.oid {
        Ok(())
    } else {
        Err(not_the_commit(&format!(
            "\"{}\" differs from its object",
            item.path.escape_debug()
        )))
    }
}

fn make_links(
    destination: &dyn FilesystemBoundary,
    source: &Path,
    written: &Written,
    instructions: Option<&BaseInstructions>,
    disk: &super::super::CopyDisk,
) -> Result<Vec<String>, WeftonError> {
    let files: BTreeSet<String> = written
        .files
        .iter()
        .chain(instructions.into_iter().flat_map(BaseInstructions::paths))
        .cloned()
        .collect();
    let chained: BTreeMap<String, String> = written.links.iter().cloned().collect();
    let mut skipped = Vec::new();
    for (rel, target) in &written.links {
        let link_dir = parent_of(rel);
        match resolve_commit_link(
            &files,
            &written.dirs,
            &chained,
            &link_dir,
            Path::new(target),
            source,
        ) {
            Some((rebased, is_dir)) => {
                if !link_dir.is_empty() {
                    ensure_contained_directory(destination, Path::new(&link_dir))
                        .map_err(|error| disk.path_error(Path::new(&link_dir), error))?;
                }
                match destination.create_symlink(Path::new(rel), Path::new(&rebased), is_dir) {
                    Ok(()) => {}
                    Err(error)
                        if cfg!(windows)
                            && matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                                if (error.code == ErrorCode::Forbidden
                                    && reason == "symlink_privilege_missing")
                                || (error.code == ErrorCode::Unsupported
                                    && reason == "file_symlink_privilege_unavailable")) =>
                    {
                        skipped.push(format!("{rel}\0{target}"));
                    }
                    Err(error) => {
                        return Err(disk.path_error(Path::new(rel), error));
                    }
                }
            }
            None => skipped.push(format!("{rel}\0{target}")),
        }
    }
    Ok(skipped)
}

/// Whether the commit can be copied at all, said before anything is written, and
/// the promise of its disk bytes when it can. The free space counts past the
/// promises other copies hold; the need counts the manifest and the descriptor
/// past the files. When the disk cannot be asked, the copy proceeds: the
/// writes still fail closed, and say that the disk is full when it is.
fn reserve(
    dir: &Path,
    size: CommitSize,
    max_bytes: u64,
    free: Option<u64>,
) -> Result<Reservation, WeftonError> {
    let need = size
        .bytes
        .saturating_add(size.files.saturating_mul(PER_FILE))
        .saturating_add(AFTER_COPY_BYTES);
    let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    if size.bytes > max_bytes {
        return Err(fail(
            ErrorCode::LimitExceeded,
            format!(
                "Review copy refused: files exceed the {max_bytes} byte limit (review.copy_max_bytes): the commit holds {} in {} files, the limit is {}. Raise it: `{raise}` / 審查副本無法建立：此提交有 {}（{} 個檔案），超過單一審查副本的上限 {}。提高上限：`{raise}`",
                human(size.bytes),
                size.files,
                human(max_bytes),
                human(size.bytes),
                size.files,
                human(max_bytes),
                raise = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "project", "limits", "set",
                ])
                .arg(format!("review.copy_max_bytes={need}")),
            ),
            vec![
                ("reason".to_string(), s("review_copy_too_large")),
                ("max_bytes".to_string(), number(max_bytes)),
                ("needed_bytes".to_string(), number(need)),
            ],
        ));
    }
    let mut held = locked();
    let taken = held.get(dir).copied().unwrap_or(0);
    let free = free
        .map(|free| free.saturating_sub(taken))
        .unwrap_or(u64::MAX);
    if need > free.saturating_sub(FREE_RESERVE) {
        return Err(fail(
            ErrorCode::LimitExceeded,
            format!(
                "Review copy refused: it needs about {} and the data disk has {} free, of which {} stay free. Free some disk space (`wefton status` shows what wefton holds); the review then starts by itself / 審查副本無法建立：約需 {}，資料磁碟剩餘 {}，其中保留 {}。請清出磁碟空間（`wefton status` 可看 wefton 占用量），之後審查會自動開始",
                human(need),
                human(free),
                human(FREE_RESERVE),
                human(need),
                human(free),
                human(FREE_RESERVE),
            ),
            vec![
                ("reason".to_string(), s("review_copy_no_space")),
                ("needed_bytes".to_string(), number(need)),
                ("free_bytes".to_string(), number(free)),
            ],
        ));
    }
    held.insert(dir.to_path_buf(), taken.saturating_add(need));
    Ok(Reservation {
        dir: Some(dir.to_path_buf()),
        bytes: need,
    })
}

fn too_many_files(limit: u64) -> WeftonError {
    fail(
        ErrorCode::LimitExceeded,
        format!(
            "Review copy refused: the commit has more than {limit} files, the most one review copy takes. Take generated or vendored files out of the repository (commit their removal and list them in .gitignore), or split the project / 審查副本無法建立：此提交超過 {limit} 個檔案。請將產生檔或第三方檔案移出儲存庫（提交刪除並列入 .gitignore），或拆分專案"
        ),
        vec![
            ("reason".to_string(), s("review_copy_too_many_files")),
            (
                "max_files".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(limit)),
            ),
        ],
    )
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod room_tests {
    use super::*;

    const SIZE: CommitSize = CommitSize {
        files: 10,
        bytes: 3 * 1024 * 1024 * 1024,
    };

    #[test]
    fn a_full_disk_is_said_with_the_size_and_the_free_space() {
        let dir = Path::new("test-full-disk-said");
        let error = reserve(dir, SIZE, u64::MAX / 2, Some(2 * FREE_RESERVE)).unwrap_err();
        assert!(error.message.contains("needs about 3.0 GB"), "{error:?}");
        assert!(error.message.contains("has 2.0 GB free"), "{error:?}");
        assert!(error.message.contains("審查副本無法建立"), "{error:?}");
    }

    #[test]
    fn the_limit_of_a_copy_is_named_with_what_raises_it() {
        let dir = Path::new("test-limit-named");
        assert!(reserve(dir, SIZE, u64::MAX / 2, Some(10 * FREE_RESERVE)).is_ok());
        assert!(reserve(dir, SIZE, 4 * FREE_RESERVE, None).is_ok());
        let error = reserve(dir, SIZE, FREE_RESERVE, None).unwrap_err();
        assert!(error.message.contains("review.copy_max_bytes"), "{error:?}");
    }

    #[test]
    fn two_copies_do_not_spend_the_same_free_space() {
        let dir = Path::new("test-two-copies-one-disk");
        let size = CommitSize {
            files: 10,
            bytes: 5 * 1024 * 1024 * 1024,
        };
        let free = 6 * 1024 * 1024 * 1024 + FREE_RESERVE;
        let first = reserve(dir, size, u64::MAX / 2, Some(free)).expect("first copy fits");
        let error = reserve(dir, size, u64::MAX / 2, Some(free)).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("review_copy_no_space".to_string())),
            "{error:?}"
        );
        drop(first);
        assert!(
            reserve(dir, size, u64::MAX / 2, Some(free)).is_ok(),
            "the promise is given back when the copy ends"
        );
    }

    #[test]
    fn two_copies_starting_together_only_one_wins() {
        use std::sync::Barrier;
        let dir = PathBuf::from("test-race-one-wins");
        let size = CommitSize {
            files: 0,
            bytes: 5 * 1024 * 1024 * 1024,
        };
        let free = 6 * 1024 * 1024 * 1024 + FREE_RESERVE;
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            // Whoever promises first holds it past its thread's end, so the
            // other always counts it.
            let first = scope.spawn(|| {
                start.wait();
                reserve(&dir, size, u64::MAX / 2, Some(free)).ok()
            });
            let second = scope.spawn(|| {
                start.wait();
                reserve(&dir, size, u64::MAX / 2, Some(free)).ok()
            });
            let held = [first.join().unwrap(), second.join().unwrap()];
            let wins = held.iter().filter(|won| won.is_some()).count();
            assert_eq!(wins, 1, "exactly one copy spends the free space");
        });
    }

    #[test]
    fn two_copies_on_two_disks_do_not_block_each_other() {
        let size = CommitSize {
            files: 10,
            bytes: 5 * 1024 * 1024 * 1024,
        };
        let free = 6 * 1024 * 1024 * 1024 + FREE_RESERVE;
        let _first =
            reserve(Path::new("test-disk-one"), size, u64::MAX / 2, Some(free)).expect("disk one");
        assert!(
            reserve(Path::new("test-disk-two"), size, u64::MAX / 2, Some(free)).is_ok(),
            "another folder's promise is not counted here"
        );
    }

    #[test]
    fn the_manifest_past_the_files_counts_against_the_disk() {
        let dir = Path::new("test-manifest-counts");
        // Content alone fits; the manifest past it does not.
        let size = CommitSize {
            files: 0,
            bytes: FREE_RESERVE - 1,
        };
        let error = reserve(dir, size, u64::MAX / 2, Some(2 * FREE_RESERVE)).unwrap_err();
        assert!(error.message.contains("needs about"), "{error:?}");
    }

    #[test]
    fn copy_tree_refuses_options_before_asking_git() {
        assert!(list(&mut |_, _, _| panic!("unexpected git call"), "--help").is_err());
    }

    #[test]
    fn a_name_that_leaves_the_copy_is_refused_by_name() {
        for name in ["../x", ".git/config", "a/.GIT/x", "git~1/x", ".git./x"] {
            let record = format!("100644 blob {} 1\t{name}", "a".repeat(40));
            let error = item(record.as_bytes()).err().expect(name);
            assert!(error.message.contains("Rename or remove"), "{error:?}");
        }
        // A backslash is an ordinary name on Linux, refused on Windows.
        let record = format!("100644 blob {} 1\ta\\b", "a".repeat(40));
        #[cfg(windows)]
        {
            let error = item(record.as_bytes()).err().expect("a\\b");
            assert!(error.message.contains("Rename or remove"), "{error:?}");
        }
        #[cfg(not(windows))]
        {
            let accepted = item(record.as_bytes()).expect("a\\b on Linux");
            assert_eq!(accepted.path, "a\\b");
        }
        let record = format!("100664 blob {} 1\tx", "a".repeat(40));
        let error = item(record.as_bytes()).err().expect("old mode");
        assert!(error.message.contains("100664"), "{error:?}");
    }
}

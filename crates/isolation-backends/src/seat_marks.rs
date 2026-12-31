//! Hidden files that git tracks must not look changed or deleted to the agent's git: the host
//! marks them skip-worktree in the index of the seat for as long as a sandbox runs there, and
//! takes back exactly the marks it set. Every git call goes through the host's one git
//! function, so no hook, monitor or filter of the repository runs outside a sandbox.
//! 被隱藏但受 git 追蹤的檔案在沙盒期間以 skip-worktree 標記，結束時只收回本程式設下的標記。

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

const FOLDER: &str = "seat-marks";
/// The lock file beside a record.
const HELD: &str = "held";
const CHUNK: usize = 500;

pub(crate) fn git(root: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let args = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
    ]
    .iter()
    .chain(args);
    // The wefton-made seat folder, plain git in it: no project record reaches here.
    let whose = wefton_foundation::git_repo::GitRepo::wefton_made();
    let output = wefton_process::worktree_git::git_output(root, args, &whose)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}

/// Every path the index holds, `/`-separated and relative. Unreadable means
/// none are known, never an error for the caller.
pub(crate) fn tracked(root: &Path) -> BTreeSet<String> {
    ls_files(root).unwrap_or_default()
}

/// Every path committed in `HEAD`, `/`-separated and relative, as bytes so
/// a name no Unicode spells counts too. The committed set both scans
/// share: what history holds is not a secret found by its content. Never
/// the mutable index: staged-but-uncommitted files, and this host's own
/// intent entries, are today's files, not history. Unreadable (no git, no
/// repo, no commit yet) means none are known, never an error.
pub(crate) fn committed(root: &Path) -> BTreeSet<Vec<u8>> {
    let Ok(out) = git(root, &["ls-tree", "-r", "-z", "--name-only", "HEAD"]) else {
        return BTreeSet::new();
    };
    out.split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

/// The paths of the index that carry a skip-worktree mark (`marked`), or that do not.
fn tagged(root: &Path, marked: bool) -> io::Result<BTreeSet<String>> {
    Ok(git(root, &["ls-files", "-v", "-z"])?
        .split(|byte| *byte == 0)
        .filter(|entry| entry.len() > 2 && entry[0].eq_ignore_ascii_case(&b'S') == marked)
        .filter_map(|entry| std::str::from_utf8(&entry[2..]).ok())
        .map(str::to_owned)
        .collect())
}

fn update(root: &Path, flag: &str, paths: &[String]) -> io::Result<()> {
    for chunk in paths.chunks(CHUNK) {
        let args: Vec<&str> = ["update-index", flag, "--"]
            .into_iter()
            .chain(chunk.iter().map(String::as_str))
            .collect();
        git(root, &args)?;
    }
    Ok(())
}

fn run_each(root: &Path, verb: &[&str], paths: &[String]) -> io::Result<()> {
    for chunk in paths.chunks(CHUNK) {
        let args: Vec<&str> = verb
            .iter()
            .copied()
            .chain(["--"])
            .chain(chunk.iter().map(String::as_str))
            .collect();
        git(root, &args)?;
    }
    Ok(())
}

/// Intent entries for hidden files git does not track: staged as empty,
/// marked below, so the agent's git never stats their masks and never
/// scoops them into a commit. The worktree files are never touched.
fn add_intent(root: &Path, paths: &[String]) -> io::Result<()> {
    run_each(root, &["add", "-N"], paths)
}

/// Intent entries for every path, chunk by chunk; a failing chunk is
/// retried path by path so one bad entry cannot take the rest, and a path
/// that cannot be added or marked is undone again. The first error, if any
/// path failed.
fn add_intent_salvaging(root: &Path, intent: &[String]) -> Option<io::Error> {
    let mut failed = None;
    for chunk in intent.chunks(CHUNK) {
        if add_intent(root, chunk)
            .and_then(|()| update(root, "--skip-worktree", chunk))
            .is_ok()
        {
            continue;
        }
        for path in chunk {
            let one = std::slice::from_ref(path);
            let outcome = add_intent(root, one).and_then(|()| update(root, "--skip-worktree", one));
            if outcome.is_ok() {
                continue;
            }
            if failed.is_none() {
                failed = outcome.err();
            }
            let _ = update(root, "--no-skip-worktree", one);
            let _ = unadd(root, one);
        }
    }
    failed
}

/// Intent entries back to untracked.
fn unadd(root: &Path, paths: &[String]) -> io::Result<()> {
    run_each(root, &["rm", "--cached", "-q"], paths)
}

/// Which of `paths` git ignores, in one `check-ignore` call over stdin:
/// ignored files need no mark, git never sees them, so they are never
/// handed to `git add -N`. Exit 1 means none are ignored; when git cannot
/// be asked, none are known, never an error for the caller (the add below
/// then fails for them as before, path by path).
fn ignored(root: &Path, paths: &[String]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    // A NUL cannot be told from the separator; such a path is asked
    // nothing and keeps today's behavior below.
    let mut input = Vec::new();
    for path in paths {
        if path.as_bytes().contains(&0) {
            continue;
        }
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    if input.is_empty() {
        return found;
    }
    let args = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "check-ignore",
        "--stdin",
        "-z",
        "--",
    ];
    let whose = wefton_foundation::git_repo::GitRepo::wefton_made();
    let mut command = match wefton_process::worktree_git::git_command(root, args, &whose) {
        Ok(command) => command,
        Err(_) => return found,
    };
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = match wefton_process::reap::Waited::spawn(&mut command) {
        Ok(child) => child,
        Err(_) => return found,
    };
    // The input is written beside the output read: a long list must not
    // wedge the pipes either way.
    let mut stdin = child.take_stdin();
    let (stdout, status) = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            if let Some(mut stdin) = stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(&input);
            }
        });
        let mut stdout = Vec::new();
        if let Some(mut out) = child.take_stdout() {
            use std::io::Read;
            let _ = out.read_to_end(&mut stdout);
        }
        writer.join().ok();
        (stdout, child.wait())
    });
    if !status.is_ok_and(|status| status.code() == Some(0)) {
        return found;
    }
    for entry in stdout.split(|byte| *byte == 0) {
        if !entry.is_empty()
            && let Ok(path) = std::str::from_utf8(entry)
        {
            found.insert(path.to_owned());
        }
    }
    found
}

/// Every path the index holds, or the git error.
fn ls_files(root: &Path) -> io::Result<BTreeSet<String>> {
    Ok(git(root, &["ls-files", "-z"])?
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .map(str::to_owned)
        .collect())
}

/// Write the record: the seat root, the marked paths, an empty divider,
/// the intent entries. Aside first, then renamed over, so a lost end finds
/// either the old record or this one, never half.
fn write_record(
    record: &Path,
    folder: &str,
    marks: &BTreeSet<String>,
    intents: &BTreeSet<String>,
) -> io::Result<()> {
    let text = std::iter::once(folder)
        .chain(marks.iter().map(String::as_str))
        .chain([""])
        .chain(intents.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\0");
    let written = record.with_extension("new");
    fs::write(&written, text)?;
    fs::rename(&written, record)?;
    Ok(())
}

/// After a failure: the record names exactly the marks that hold — the
/// prior record plus what of this call's paths git shows marked — so a
/// later take-back cleans what this call set and nothing is promised that
/// is not there. When git cannot say what holds, the record stays as
/// written (naming more): take-back only touches marks it finds, so
/// over-naming still cleans safely.
#[allow(clippy::too_many_arguments)]
fn reconcile(
    record: &Path,
    folder: &str,
    prior_marks: &BTreeSet<String>,
    prior_intents: &BTreeSet<String>,
    new: &[String],
    intent: &[String],
    root: &Path,
) {
    let (Ok(still), Ok(present)) = (tagged(root, true), ls_files(root)) else {
        return;
    };
    let mut marks = prior_marks.clone();
    marks.extend(new.iter().filter(|path| still.contains(*path)).cloned());
    let mut intents = prior_intents.clone();
    intents.extend(
        intent
            .iter()
            .filter(|path| still.contains(*path) && present.contains(*path))
            .cloned(),
    );
    if marks.is_empty() && intents.is_empty() {
        // Nothing holds, so nothing stays on record: the seat is clean,
        // and a later take-back finds nothing to do.
        let _ = fs::remove_file(record);
    } else {
        let _ = write_record(record, folder, &marks, &intents);
    }
}

/// The marks one sandbox holds; dropping it gives them back.
///
/// The record of a seat (its folder, then the marked paths) is written before a mark is set, so
/// a lost end leaves nothing unnamed. Every sandbox of the seat holds a shared lock on the file
/// beside it: the kernel, not a process list, says whether one still runs.
pub struct SeatMarks {
    record: PathBuf,
    hold: File,
}

fn held_file(record: &Path) -> PathBuf {
    record.with_extension(HELD)
}

fn open_lock(file: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file)
}

/// The turn of one caller at the records; released when it is dropped.
fn gate(record: &Path) -> io::Result<File> {
    let folder = record
        .parent()
        .ok_or_else(|| io::Error::other("no folder"))?;
    fs::create_dir_all(folder)?;
    let gate = open_lock(&folder.join(".lock"))?;
    gate.lock()?;
    Ok(gate)
}

fn alone(hold: &File) -> io::Result<bool> {
    match hold.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

/// A record: the seat root, the marked paths, the intent entries.
type Record = Option<(PathBuf, BTreeSet<String>, BTreeSet<String>)>;

fn read(record: &Path) -> io::Result<Record> {
    let text = match fs::read_to_string(record) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut parts = text.split('\0').map(str::to_owned);
    let root = PathBuf::from(parts.next().unwrap_or_default());
    // The marks, then an empty divider, then the intent entries. Records
    // that predate intent entries have no divider and no third part.
    let mut marks = BTreeSet::new();
    let mut intent = BTreeSet::new();
    let mut past = false;
    for part in parts {
        if !past && part.is_empty() {
            past = true;
            continue;
        }
        if part.is_empty() {
            continue;
        }
        if past {
            intent.insert(part);
        } else {
            marks.insert(part);
        }
    }
    Ok(Some((root, marks, intent)))
}

/// Take the marks of the record back. The caller has the gate and is alone at the seat.
fn take_back(record: &Path) -> io::Result<()> {
    if let Some((root, marks, intent)) = read(record)? {
        if root.join(".git").exists() {
            // Intent entries are marked too, and git refuses to remove a
            // marked entry: unmark every recorded path first.
            let recorded: BTreeSet<String> =
                marks.into_iter().chain(intent.iter().cloned()).collect();
            let still = tagged(&root, true)?;
            let unmark: Vec<String> = recorded.intersection(&still).cloned().collect();
            update(&root, "--no-skip-worktree", &unmark)?;
            // Intent entries this host added go back to untracked; their
            // worktree files were never touched. Entries already gone are
            // clean, not an error, so only present ones are removed.
            let present = tracked(&root);
            let intent: Vec<String> = intent
                .into_iter()
                .filter(|path| present.contains(path))
                .collect();
            if !intent.is_empty() {
                unadd(&root, &intent)?;
            }
        }
        fs::remove_file(record)?;
    }
    Ok(())
}

impl SeatMarks {
    /// Mark the tracked files of `root` among `hidden`. A mark that is already there is the
    /// person's (or another sandbox's) and is not counted as this host's.
    /// Hidden files git does not track get intent entries first, marked the
    /// same way, so the agent's git skips their masks instead of choking on
    /// them; taking back removes the entries again.
    pub fn set(data_dir: &Path, root: &Path, hidden: &BTreeSet<&str>) -> io::Result<Self> {
        let name = crate::project_view::hex(root.as_os_str().as_encoded_bytes());
        let record = data_dir.join(FOLDER).join(name);
        let _gate = gate(&record)?;
        let hold = open_lock(&held_file(&record))?;
        if alone(&hold)? {
            // Whatever a lost end left behind goes first.
            take_back(&record)?;
            hold.unlock()?;
        }
        hold.lock_shared()?;
        if root.join(".git").exists() {
            let unmarked = tagged(root, false)?;
            let marked = tagged(root, true)?;
            let new: Vec<String> = unmarked
                .iter()
                .filter(|path| hidden.contains(path.as_str()))
                .cloned()
                .collect();
            // In the index already (tracked, marked, or the person's own
            // intent) is not this host's to add. Folders need no entry: an
            // overmounted folder is empty, and git walks past empty folders.
            // Ignored files need no mark either: git never sees them.
            let candidates: Vec<String> = hidden
                .iter()
                .filter(|path| !unmarked.contains(**path) && !marked.contains(**path))
                .map(|path| path.to_string())
                .filter(|path| !root.join(path).is_dir())
                .collect();
            let skip = ignored(root, &candidates);
            let intent: Vec<String> = candidates
                .into_iter()
                .filter(|path| !skip.contains(path))
                .collect();
            if !new.is_empty() || !intent.is_empty() {
                let folder = root
                    .to_str()
                    .ok_or_else(|| io::Error::other("the seat path is not Unicode"))?;
                let (prior_marks, prior_intents) = read(&record)?.map_or_else(
                    || (BTreeSet::new(), BTreeSet::new()),
                    |(_, marks, intent)| (marks, intent),
                );
                let mut marks = prior_marks.clone();
                marks.extend(new.iter().cloned());
                let mut intents = prior_intents.clone();
                intents.extend(intent.iter().cloned());
                write_record(&record, folder, &marks, &intents)?;
                // The record names them before git holds them: a lost end
                // takes back exactly what is there. Tracked files are
                // marked first, so their marks hold even when an intent
                // entry below fails; the record is then cut back to the
                // marks that hold.
                let failed = match update(root, "--skip-worktree", &new) {
                    Ok(()) => add_intent_salvaging(root, &intent),
                    Err(error) => {
                        let _ = update(root, "--no-skip-worktree", &new);
                        Some(error)
                    }
                };
                if let Some(error) = failed {
                    reconcile(
                        &record,
                        folder,
                        &prior_marks,
                        &prior_intents,
                        &new,
                        &intent,
                        root,
                    );
                    return Err(error);
                }
            }
        }
        Ok(Self { record, hold })
    }
}

impl Drop for SeatMarks {
    fn drop(&mut self) {
        let back = gate(&self.record).and_then(|_gate| {
            self.hold.unlock()?;
            if alone(&self.hold)? {
                take_back(&self.record)?;
                fs::remove_file(held_file(&self.record))?;
            }
            Ok(())
        });
        // Kept in the record: the next start or recovery tries again.
        if let Err(error) = back {
            wefton_foundation::eprintln_clean!(
                "wefton: the marks on hidden files were not taken back yet ({error}) / 隱藏檔案的標記尚未收回（{error}）"
            );
        }
    }
}

/// Take back the marks of every seat whose sandbox is gone without having done so.
pub fn take_back_lost(data_dir: &Path) {
    let Ok(entries) = fs::read_dir(data_dir.join(FOLDER)) else {
        return;
    };
    for held in entries.flatten().map(|entry| entry.path()) {
        if held.extension().is_none_or(|end| end != HELD) {
            continue;
        }
        let record = held.with_extension("");
        // A seat that cannot be done now stays in its record.
        let _ = gate(&record).and_then(|_gate| {
            let hold = open_lock(&held)?;
            if alone(&hold)? {
                take_back(&record)?;
                fs::remove_file(&held)?;
            }
            Ok(())
        });
    }
}

#[cfg(test)]
#[path = "seat_marks_tests.rs"]
mod tests;

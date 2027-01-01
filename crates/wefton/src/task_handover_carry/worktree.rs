use super::*;

pub(super) struct StatusEntry {
    pub(super) code: [u8; 2],
    pub(super) path: Vec<u8>,
    renamed_from: Option<Vec<u8>>,
}

/// Parse `status --porcelain=v1 -z` output (bounded by the caller).
/// Paths stay bytes: no name is ever rewritten to carry it.
pub(super) fn parse_status_z(output: &[u8]) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut parts = output.split(|byte| *byte == 0);
    while let Some(entry) = parts.next() {
        if entry.is_empty() {
            continue;
        }
        if entries.len() > CARRY_MAX_FILES {
            break;
        }
        if entry.len() < 4 {
            continue;
        }
        let code = [entry[0], entry[1]];
        // A rename lists the new path first and the old one after; the
        // carry reads the new one and drops the old one from its tree.
        let renamed_from = if (code[0] == b'R' || code[0] == b'C') && entry[2] == b' ' {
            parts.next().and_then(|old| {
                if old.is_empty() {
                    None
                } else {
                    Some(old.to_vec())
                }
            })
        } else {
            None
        };
        let raw = if entry[2] == b' ' { &entry[3..] } else { entry };
        if raw.is_empty() {
            continue;
        }
        entries.push(StatusEntry {
            code,
            path: raw.to_vec(),
            renamed_from,
        });
    }
    entries
}

/// A relative path the carry may read: no escape, no `.git`, no
/// control character (paths frame `mktree` input).
pub(super) fn safe_rel(path: &[u8]) -> bool {
    if path.is_empty() || path.starts_with(b"/") {
        return false;
    }
    if path.iter().any(|byte| byte.is_ascii_control()) {
        return false;
    }
    for part in path.split(|byte| *byte == b'/') {
        if part.is_empty() || part == b"." || part == b".." || part == b".git" {
            return false;
        }
    }
    true
}

/// A path whose file name (or any folder on its way) looks like a
/// secret: `.env` files, key files, sign-in files. Matching errs on
/// the safe side: a matched file is not committed, only named.
pub(super) fn secret_like(path: &[u8]) -> bool {
    let lower = path.to_ascii_lowercase();
    for part in lower.split(|byte| *byte == b'/') {
        if part.is_empty() {
            continue;
        }
        // `.env`, `.env.local`, ...
        if part == b".env" || part.starts_with(b".env.") {
            return true;
        }
        // Key files by extension or well-known name.
        if let Some(dot) = part.iter().rposition(|byte| *byte == b'.') {
            match &part[dot + 1..] {
                b"pem" | b"key" | b"p12" | b"pfx" | b"jks" | b"keystore" => return true,
                _ => {}
            }
        }
        if matches!(
            part,
            b"id_rsa"
                | b"id_ecdsa"
                | b"id_ed25519"
                | b"id_dsa"
                | b"private_key"
                | b"private-key"
                | b"secret_key"
                | b"secret-key"
        ) {
            return true;
        }
        // Numbered host keys (`id_rsa.1`); public halves (`.pub`)
        // travel — they are meant to be shared.
        if (part.starts_with(b"id_rsa.")
            || part.starts_with(b"id_ecdsa.")
            || part.starts_with(b"id_ed25519.")
            || part.starts_with(b"id_dsa."))
            && !part.ends_with(b".pub")
        {
            return true;
        }
        // Sign-ins, tokens, passwords, credentials.
        for word in [
            "secret".as_bytes(),
            "credential".as_bytes(),
            "private_key".as_bytes(),
            "private-key".as_bytes(),
            "signin".as_bytes(),
            "sign-in".as_bytes(),
            "sign_in".as_bytes(),
            "auth_token".as_bytes(),
            "authtoken".as_bytes(),
            "password".as_bytes(),
            "passwd".as_bytes(),
        ] {
            if part.windows(word.len()).any(|window| window == word) {
                return true;
            }
        }
    }
    false
}

pub(super) fn is_commit_id(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Read the old seat's work: its HEAD, every uncommitted path, the
/// ignored names, and the state line. Committed work needs no range:
/// the branch move carries the whole head. Refuses naming the folder
/// when the work cannot be proven or is too large. A folder without
/// git is not refused: there is simply nothing provable to carry.
pub(super) fn read_old_work(
    ctx: &Folders,
    old: &str,
    old_folder: &str,
) -> Result<OldWork, WeftonError> {
    let from = Path::new(old_folder);
    let whose = ctx.whose(from);
    let unreadable = |why: &str| {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot read the old seat {old}'s folder {old_folder} ({why}); it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取舊席位 {old} 的資料夾 {old_folder}（{why}）；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            old_folder,
        )
    };
    // No `.git` (a plain folder, or a linked worktree's pointer file
    // missing): git would read an enclosing repository instead, so no
    // git call runs here at all.
    if !from.join(".git").exists() {
        return no_repo_work(from);
    }
    let head = git_text(from, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    let Some(head) = head else {
        let mut work = OldWork::empty();
        work.word = "the old seat's folder has no commit yet; nothing to carry".to_string();
        return Ok(work);
    };
    let (status, cut) = git_output_capped(
        from,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
        &whose,
        CARRY_MAX_FILES * 300 + 1024,
    )
    .ok_or_else(|| unreadable("its status cannot be listed"))?;
    if cut {
        return Err(too_large(old, old_folder, "the changed files"));
    }
    let mut tracked = Vec::new();
    let mut untracked = Vec::new();
    let mut secrets = Vec::new();
    for entry in parse_status_z(&status) {
        if !safe_rel(&entry.path) {
            return Err(unreadable(&format!(
                "it holds an unsafe path {}",
                truncate_lossy(&entry.path, 120)
            )));
        }
        if let Some(from) = &entry.renamed_from
            && !safe_rel(from)
        {
            return Err(unreadable(&format!(
                "it holds an unsafe path {}",
                truncate_lossy(from, 120)
            )));
        }
        match entry.code {
            [b'?', b'?'] => {
                if secret_like(&entry.path) {
                    secrets.push(entry.path);
                } else {
                    untracked.push(entry.path);
                }
            }
            [b'!', b'!'] => {}
            _ => tracked.push(TrackedChange {
                path: entry.path,
                renamed_from: entry.renamed_from,
            }),
        }
    }
    if tracked.len() + untracked.len() + secrets.len() > CARRY_MAX_FILES {
        return Err(too_large(old, old_folder, "the changed files"));
    }
    // A secret-like name git cannot spell in our words still refuses:
    // silently dropping it would lose the warning, carrying it would
    // publish it.
    for secret in &secrets {
        if String::from_utf8(secret.clone()).is_err() {
            return Err(unreadable(
                "it holds a secret-like file with a name that cannot be shown",
            ));
        }
    }
    let (ignored_names, ignored_total, ignored_capped) = read_ignored(from, &whose)
        .ok_or_else(|| unreadable("its ignored files cannot be listed"))?;
    let state_note = read_state_note(from, &whose);
    // Charge each carried worktree file once. The diff is not carried;
    // counting it as well would reject files within the carry budget.
    let mut bytes = 0u64;
    for change in &tracked {
        // Directories are gitlinks or replacements; their individual
        // untracked children, if any, are charged below.
        if join_rel(from, &change.path)
            .and_then(|path| std::fs::symlink_metadata(path).ok())
            .is_some_and(|metadata| metadata.file_type().is_dir())
        {
            continue;
        }
        // Absent is a deletion: nothing to measure.
        if let Some(size) = estimate_bytes(from, &change.path) {
            bytes += size;
            if bytes > CARRY_MAX_BYTES {
                return Err(too_large(old, old_folder, "the uncommitted diff"));
            }
        }
    }
    for path in &untracked {
        bytes +=
            estimate_bytes(from, path).ok_or_else(|| unreadable("its files cannot be measured"))?;
        if bytes > CARRY_MAX_BYTES {
            return Err(too_large(old, old_folder, "untracked files"));
        }
    }
    Ok(OldWork {
        head: Some(head),
        tracked,
        untracked,
        secrets,
        ignored_names,
        ignored_total,
        ignored_capped,
        state_note,
        word: String::new(),
    })
}

/// The old folder is not a readable repository: its files stay where
/// they are, named with a word. Never refused — except a folder that
/// exists but cannot be listed at all: what cannot be proven cannot
/// be handed over sight unseen.
fn no_repo_work(from: &Path) -> Result<OldWork, WeftonError> {
    let mut work = OldWork::empty();
    match folder_names(from) {
        FolderNames::Missing => {
            work.word = "the old seat's folder is missing; nothing to carry".to_string();
        }
        FolderNames::Empty => {
            work.word = "the old seat's folder holds no files; nothing to carry".to_string();
        }
        FolderNames::Names(names) => {
            let total = names.len();
            let shown: Vec<String> = names.into_iter().take(CARRY_MAX_NAMES).collect();
            work.ignored_capped = total > shown.len();
            work.ignored_names = shown;
            work.ignored_total = total;
            work.word =
                "the old seat's folder is not a git repository; its files stay there".to_string();
        }
        FolderNames::Unreadable => {
            return Err(refused(
                "handover_carry_unreadable",
                format!(
                    "hand-over cannot list the old seat's folder {}; it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法列出舊席位的資料夾 {}；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
                    from.display(),
                    from.display(),
                ),
                &from.display().to_string(),
            ));
        }
    }
    Ok(work)
}

enum FolderNames {
    Missing,
    Empty,
    Names(Vec<String>),
    Unreadable,
}

/// Top-level names of a folder that is not a repository, at most.
fn folder_names(dir: &Path) -> FolderNames {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return FolderNames::Missing;
        }
        Err(_) => return FolderNames::Unreadable,
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        if names.len() > CARRY_MAX_NAMES {
            break;
        }
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    if names.is_empty() {
        FolderNames::Empty
    } else {
        FolderNames::Names(names)
    }
}

/// Ignored paths, collapsed to folders, named at most 20 and then the
/// number. `None` when git cannot list them.
fn read_ignored(
    from: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<(Vec<String>, usize, bool)> {
    // `normal` untracked mode: `no` would hide the ignored files too.
    let (out, cut) = git_output_capped(
        from,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
            "--untracked-files=normal",
        ],
        whose,
        65_536,
    )?;
    let mut names = Vec::new();
    let mut total = 0usize;
    for entry in parse_status_z(&out) {
        if entry.code != *b"!!" {
            continue;
        }
        total += 1;
        if names.len() < CARRY_MAX_NAMES {
            names.push(String::from_utf8_lossy(&entry.path).into_owned());
        }
    }
    Some((names, total, cut))
}

pub(super) fn truncate_lossy(path: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(path);
    if text.chars().count() <= max {
        text.into_owned()
    } else {
        let kept: String = text.chars().take(max).collect();
        format!("{kept}…")
    }
}

/// Join a git byte path onto a folder. `None` where the platform
/// cannot spell it (non-UTF-8 outside unix).
pub(super) fn join_rel(root: &Path, rel: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(root.join(std::ffi::OsStr::from_bytes(rel)))
    }
    #[cfg(not(unix))]
    {
        let rel = std::str::from_utf8(rel).ok()?;
        Some(root.join(rel))
    }
}

/// Estimated size of one worktree path: `None` when absent (a
/// deletion) or unmeasurable. The build enforces the exact budget on
/// the bytes it really hashes.
fn estimate_bytes(root: &Path, rel: &[u8]) -> Option<u64> {
    let path = join_rel(root, rel)?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if meta.is_file() || meta.file_type().is_symlink() {
        Some(meta.len())
    } else if meta.is_dir() {
        walk_bytes(&path)
    } else {
        Some(0)
    }
}

fn walk_bytes(dir: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        if next.file_name().is_some_and(|name| name == ".git") {
            continue;
        }
        let entries = std::fs::read_dir(&next).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            seen += 1;
            if seen > CARRY_MAX_FILES {
                return None;
            }
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() || kind.is_symlink() {
                total += entry.metadata().ok()?.len();
                if total > CARRY_MAX_BYTES {
                    return None;
                }
            }
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

    #[test]
    fn brk_tracked_change_double_counts_diff_and_file() {
        let (_root, old, _, _) = clones();
        std::fs::write(old.join("big.txt"), vec![b'a'; 3 * 1024 * 1024]).unwrap();
        said(&old, &["add", "big.txt"]);
        said(&old, &["commit", "-qm", "base big"]);
        std::fs::write(old.join("big.txt"), vec![b'b'; 3 * 1024 * 1024]).unwrap();
        assert!(read_old_work(&ctx(), "w-old", old.to_str().unwrap()).is_ok());
    }

    #[test]
    fn status_parse_and_safe_rel_keep_bytes() {
        let entries = parse_status_z(b"M  README.md\0?? new.txt\0R  renamed.txt\0old.txt\0");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, b"README.md");
        assert_eq!(entries[1].path, b"new.txt");
        assert_eq!(entries[2].path, b"renamed.txt");
        assert_eq!(
            entries[2].renamed_from.as_deref(),
            Some(b"old.txt".as_slice())
        );
        assert!(safe_rel(b"a/b.txt"));
        assert!(!safe_rel(b"../escape"));
        assert!(!safe_rel(b"/abs"));
        assert!(!safe_rel(b".git/config"));
        assert!(!safe_rel(b"sub/.git/x"));
        assert!(!safe_rel(b""));
        assert!(!safe_rel(b"a\nb"));
        // Non-UTF-8 names are paths too, never rewritten.
        assert!(safe_rel(b"latin-\xff.txt"));
    }

    #[test]
    fn read_old_work_reports_head_tracked_untracked_secrets_and_ignored() {
        let (_root, old, _new, _base) = clones();
        std::fs::write(old.join("README.md"), "base\nrepair\n").expect("write");
        said(&old, &["commit", "-qam", "repair"]);
        std::fs::write(old.join("README.md"), "base\nrepair\nmore\n").expect("write");
        std::fs::write(old.join("notes.txt"), "half\n").expect("write");
        std::fs::write(old.join(".env"), "FAKE_KEY=for-tests-only\n").expect("write");
        std::fs::write(old.join(".gitignore"), "cache/\n").expect("write");
        std::fs::create_dir_all(old.join("cache")).expect("mkdir");
        std::fs::write(old.join("cache/x.bin"), "zzz").expect("write");
        let head = said(&old, &["rev-parse", "HEAD"]);
        let work = read(&old);
        assert_eq!(work.head.as_deref(), Some(head.as_str()));
        assert_eq!(work.tracked.len(), 1);
        assert_eq!(work.tracked[0].path, b"README.md");
        assert_eq!(work.untracked.len(), 2);
        assert_eq!(work.secrets, vec![b".env".to_vec()]);
        assert!(work.ignored_total >= 1, "{work:?}");
        assert!(
            work.ignored_names.iter().any(|name| name.contains("cache")),
            "{work:?}"
        );
        assert!(work.uncommitted());
    }

    #[test]
    fn read_old_work_names_staged_differs_in_one_line() {
        let (_root, old, _new, _base) = clones();
        std::fs::write(old.join("README.md"), "base\nstaged\n").expect("write");
        said(&old, &["add", "README.md"]);
        std::fs::write(old.join("README.md"), "base\nstaged\nand-more\n").expect("write");
        let work = read(&old);
        assert!(
            work.state_note.contains("staged version differs"),
            "{work:?}"
        );
        assert!(work.state_note.contains("README.md"), "{work:?}");
    }

    #[test]
    fn read_old_work_files_without_repo_are_a_word_not_a_refusal() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let plain = root.path().join("plain");
        std::fs::create_dir_all(&plain).expect("mkdir");
        std::fs::write(plain.join("half.txt"), "half\n").expect("write");
        let work = read(&plain);
        assert!(work.head.is_none());
        assert!(!work.uncommitted());
        assert!(work.word.contains("not a git repository"), "{}", work.word);
        assert!(
            work.ignored_names.iter().any(|name| name == "half.txt"),
            "{work:?}"
        );
    }

    #[test]
    fn read_old_work_too_large_refuses() {
        let (_root, old, _new, _base) = clones();
        let big = vec![b'x'; CARRY_MAX_BYTES as usize + 1];
        std::fs::write(old.join("big.bin"), &big).expect("write");
        let error = read_old_work(&ctx(), "w-old", old.to_str().expect("utf8")).expect_err("large");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("handover_carry_too_large".to_string())),
            "{}",
            error.message
        );
    }
}

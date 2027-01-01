use super::*;

/// One tree entry: a blob (file, executable, symlink) or a submodule
/// pointer carried as-is.
struct TreeEntry {
    mode: String,
    kind: String,
    sha: String,
}

/// Build the unfinished commit: the old HEAD's tree overlaid with the
/// worktree's truth, committed on the old head. Reads the old folder
/// as plain bytes (never its index); writes only the new seat's
/// object store. Paths stay bytes end to end.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_unfinished(
    ctx: &Folders,
    dest: &Path,
    from: &Path,
    work: &OldWork,
    old: &str,
    old_folder: &str,
    new_folder: &str,
    head: &str,
) -> Result<(String, usize), WeftonError> {
    let dest_whose = ctx.whose(dest);
    let from_whose = ctx.whose(from);
    let subject = format!("{UNFINISHED_SUBJECT_PREFIX}{old}");
    let mut overlay = read_base_tree(from, &from_whose, head, old, old_folder)?;
    let mut budget = CARRY_MAX_BYTES;
    let mut skipped = 0usize;
    for change in &work.tracked {
        if let Some(prev) = &change.renamed_from {
            overlay.remove(prev);
        }
        // A tracked file replaced by a directory is a deletion of the
        // file; its children are added from the untracked entries below.
        // Only an existing gitlink can represent a directory itself.
        if overlay
            .get(&change.path)
            .is_none_or(|entry| entry.mode != "160000")
            && join_rel(from, &change.path)
                .and_then(|path| std::fs::symlink_metadata(path).ok())
                .is_some_and(|metadata| metadata.file_type().is_dir())
        {
            overlay.remove(&change.path);
            continue;
        }
        match hash_worktree_file(
            from,
            dest,
            &dest_whose,
            &from_whose,
            &change.path,
            &mut budget,
            old,
            old_folder,
            new_folder,
        )? {
            Hashed::Entry(mode, kind, sha) => {
                overlay.insert(change.path.clone(), TreeEntry { mode, kind, sha });
            }
            // Absent is a deletion.
            Hashed::Absent => {
                overlay.remove(&change.path);
            }
            Hashed::Skipped => skipped += 1,
        }
    }
    for path in &work.untracked {
        match hash_worktree_file(
            from,
            dest,
            &dest_whose,
            &from_whose,
            path,
            &mut budget,
            old,
            old_folder,
            new_folder,
        )? {
            Hashed::Entry(mode, kind, sha) => {
                overlay.insert(path.clone(), TreeEntry { mode, kind, sha });
            }
            Hashed::Absent => {
                return Err(refused(
                    "handover_carry_unreadable",
                    format!(
                        "hand-over cannot carry: {} vanished from {old_folder} mid-carry; run the same hand-over again / 移交無法攜帶：{} 在攜帶途中從 {old_folder} 消失；請重跑同一移交",
                        truncate_lossy(path, 120),
                        truncate_lossy(path, 120),
                    ),
                    old_folder,
                ));
            }
            Hashed::Skipped => skipped += 1,
        }
    }
    let tree = write_tree(dest, &dest_whose, &overlay, new_folder)?;
    let mut body = format!(
        "Carried by task hand-over from {old} ({old_folder}). Unproven: inspect before building on it."
    );
    let mut names: Vec<&[u8]> = work
        .tracked
        .iter()
        .map(|change| change.path.as_slice())
        .chain(work.untracked.iter().map(Vec::as_slice))
        .collect();
    names.sort_unstable();
    if !names.is_empty() {
        let shown: Vec<String> = names
            .iter()
            .take(12)
            .map(|name| truncate_lossy(name, 80))
            .collect();
        body.push_str(&format!("\nFiles ({}): {}", names.len(), shown.join(", ")));
        if names.len() > 12 {
            body.push_str(&format!(" and {} more", names.len() - 12));
        }
        body.push('.');
    }
    let mut args = commit_identity(&dest_whose, old);
    args.push("commit-tree".to_string());
    args.push(tree);
    args.push("-p".to_string());
    args.push(head.to_string());
    args.push("-m".to_string());
    args.push(subject);
    args.push("-m".to_string());
    args.push(body);
    let sha = git_run_owned(dest, &args, &dest_whose)
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|sha| is_commit_id(sha))
        .ok_or_else(|| target_unreadable(new_folder))?;
    Ok((sha, skipped))
}

/// Fetch one commit's objects without setting a ref (FETCH_HEAD only),
/// then prove they arrived.
pub(super) fn fetch_objects(
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    old_folder: &str,
    sha: &str,
    new_folder: &str,
) -> Result<(), WeftonError> {
    let argv: Vec<String> = ["fetch", "--quiet", "--no-tags", old_folder, sha]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    match git_out(dest, &argv, None, dest_whose) {
        Some(output) if output.exit_code == 0 => {}
        output => {
            let said = output
                .as_ref()
                .map(git_said)
                .unwrap_or_else(|| "git could not start".to_string());
            return Err(refused(
                "handover_carry_unreadable",
                format!(
                    "hand-over cannot fetch the old seat's work from {old_folder} ({said}); run the same hand-over again, or add --without-work to proceed without the work / 移交無法從 {old_folder} 取回舊席位的工作（{said}）；請重跑同一移交，或加 --without-work 不攜帶工作繼續"
                ),
                old_folder,
            ));
        }
    }
    if git_run(
        dest,
        &["cat-file", "-e", &format!("{sha}^{{commit}}")],
        dest_whose,
    )
    .is_none()
    {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot verify the old seat's work in {new_folder} — fix it there, then run the same hand-over again, or add --without-work to proceed without the work / 移交無法在 {new_folder} 驗證舊席位的工作——請在該處修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            new_folder,
        ));
    }
    Ok(())
}

/// The old HEAD's tree, read-only: path bytes to entry. Bounded;
/// anything unparseable or unsafe refuses loudly, never silently
/// dropped.
fn read_base_tree(
    from: &Path,
    from_whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    old: &str,
    old_folder: &str,
) -> Result<BTreeMap<Vec<u8>, TreeEntry>, WeftonError> {
    let unreadable = || {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot read the old seat {old}'s tree in {old_folder}; it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取舊席位 {old} 在 {old_folder} 的樹；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            old_folder,
        )
    };
    let (out, cut) = git_output_capped(
        from,
        &["ls-tree", "-r", "-z", head, "--"],
        from_whose,
        CARRY_MAX_TREE * 160 + 1024,
    )
    .ok_or_else(unreadable)?;
    if cut {
        return Err(too_large(old, old_folder, "the old seat's tree"));
    }
    let mut base = BTreeMap::new();
    for part in out.split(|byte| *byte == 0) {
        if part.is_empty() {
            continue;
        }
        if base.len() >= CARRY_MAX_TREE {
            return Err(too_large(old, old_folder, "the old seat's tree"));
        }
        let tab = part.iter().position(|byte| *byte == b'\t');
        let Some(tab) = tab else {
            return Err(unreadable());
        };
        let (meta, path) = (&part[..tab], &part[tab + 1..]);
        let mut meta = meta.splitn(3, |byte| *byte == b' ');
        let (mode, kind, sha) = (
            meta.next().unwrap_or(b""),
            meta.next().unwrap_or(b""),
            meta.next().unwrap_or(b""),
        );
        let known = matches!(
            (mode, kind),
            (b"100644" | b"100755" | b"120000", b"blob") | (b"160000", b"commit")
        );
        if !known || sha.len() != 40 || !sha.iter().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(unreadable());
        }
        if !safe_rel(path) {
            return Err(unreadable());
        }
        base.insert(
            path.to_vec(),
            TreeEntry {
                mode: String::from_utf8_lossy(mode).into_owned(),
                kind: String::from_utf8_lossy(kind).into_owned(),
                sha: String::from_utf8_lossy(sha).into_owned(),
            },
        );
    }
    Ok(base)
}

enum Hashed {
    Entry(String, String, String),
    Absent,
    Skipped,
}

/// Hash one worktree path's truth into the new seat's object store:
/// files by bytes with the worktree's executable bit, symlinks by
/// target, submodules at their worktree HEAD. Only a missing file
/// means deletion; any other failure refuses loudly. The file is
/// checked and read through the same open handle.
#[allow(clippy::too_many_arguments)]
fn hash_worktree_file(
    from: &Path,
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    from_whose: &wefton_foundation::git_repo::GitRepo,
    rel: &[u8],
    budget: &mut u64,
    old: &str,
    old_folder: &str,
    new_folder: &str,
) -> Result<Hashed, WeftonError> {
    let shown = truncate_lossy(rel, 120);
    let unreadable = |why: &str| {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot carry {shown} in {old_folder} ({why}); run the same hand-over again / 移交無法攜帶 {old_folder} 的 {shown}（{why}）；請重跑同一移交"
            ),
            old_folder,
        )
    };
    let Some(path) = join_rel(from, rel) else {
        return Err(unreadable("its name cannot be spelled here"));
    };
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Hashed::Absent);
        }
        Err(error) => return Err(unreadable(&error.to_string())),
    };
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&path).map_err(|error| unreadable(&error.to_string()))?;
        #[cfg(unix)]
        let bytes = {
            use std::os::unix::ffi::OsStrExt;
            target.as_os_str().as_bytes().to_vec()
        };
        #[cfg(not(unix))]
        let bytes = target.to_string_lossy().into_owned().into_bytes();
        spend(budget, bytes.len() as u64, old, old_folder)?;
        let sha = hash_blob(dest, dest_whose, &bytes, new_folder)?;
        return Ok(Hashed::Entry("120000".to_string(), "blob".to_string(), sha));
    }
    if meta.is_dir() {
        // A submodule carried at its worktree HEAD: the gitlink as it
        // lies on disk. Anything else directory-shaped cannot sit in
        // a tree; the state note names it.
        let sub = git_text(
            &path,
            &["rev-parse", "--verify", "HEAD^{commit}"],
            from_whose,
        )
        .filter(|head| is_commit_id(head));
        return match sub {
            Some(sha) => Ok(Hashed::Entry(
                "160000".to_string(),
                "commit".to_string(),
                sha,
            )),
            None => Ok(Hashed::Skipped),
        };
    }
    if !meta.is_file() {
        // A fifo, socket, device: the unfinished tree cannot hold it;
        // the count says so.
        return Ok(Hashed::Skipped);
    }
    let mut file = std::fs::File::open(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return unreadable("it vanished mid-carry");
        }
        unreadable(&error.to_string())
    })?;
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    #[cfg(not(unix))]
    let executable = false;
    let before = file
        .metadata()
        .map_err(|error| unreadable(&error.to_string()))?;
    let mut bytes = Vec::new();
    {
        use std::io::Read;
        (&mut file)
            .take(CARRY_MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| unreadable(&error.to_string()))?;
    }
    // The same handle, before and after: a file that changed
    // mid-carry refuses loudly instead of carrying torn bytes.
    let after = file
        .metadata()
        .map_err(|error| unreadable(&error.to_string()))?;
    let changed = before.len() != after.len()
        || before.file_type() != after.file_type()
        || (before.modified().is_ok()
            && after.modified().is_ok()
            && before.modified().ok() != after.modified().ok());
    if changed {
        return Err(unreadable("it changed mid-carry"));
    }
    spend(budget, bytes.len() as u64, old, old_folder)?;
    let sha = hash_blob(dest, dest_whose, &bytes, new_folder)?;
    Ok(Hashed::Entry(
        if executable {
            "100755".to_string()
        } else {
            "100644".to_string()
        },
        "blob".to_string(),
        sha,
    ))
}

fn spend(budget: &mut u64, len: u64, old: &str, old_folder: &str) -> Result<(), WeftonError> {
    if len > *budget {
        return Err(too_large(old, old_folder, "the uncommitted files"));
    }
    *budget -= len;
    Ok(())
}

fn hash_blob(
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    bytes: &[u8],
    new_folder: &str,
) -> Result<String, WeftonError> {
    git_stdin_output(dest, &["hash-object", "-w", "--stdin"], dest_whose, bytes)
        .filter(|output| output.exit_code == 0)
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|sha| is_commit_id(sha))
        .ok_or_else(|| target_unreadable(new_folder))
}

/// Write the overlaid files as git trees, bottom-up: each level goes
/// through `mktree -z` once, deepest first. Deterministic byte order,
/// so a re-run builds the identical tree.
fn write_tree(
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    files: &BTreeMap<Vec<u8>, TreeEntry>,
    new_folder: &str,
) -> Result<String, WeftonError> {
    let mut dirs: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
    dirs.insert(Vec::new());
    for path in files.keys() {
        let mut dir = parent_of(path);
        while !dir.is_empty() {
            dirs.insert(dir.to_vec());
            dir = parent_of(dir);
        }
    }
    let mut ordered: Vec<&[u8]> = dirs.iter().map(Vec::as_slice).collect();
    ordered.sort_by(|a, b| dir_depth(b).cmp(&dir_depth(a)).then(a.cmp(b)));
    let mut computed: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    for dir in ordered {
        let mut children: Vec<(Vec<u8>, bool, String, String, String)> = Vec::new();
        for (path, entry) in files {
            if parent_of(path) != dir {
                continue;
            }
            let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
            children.push((
                name.to_vec(),
                false,
                entry.mode.clone(),
                entry.kind.clone(),
                entry.sha.clone(),
            ));
        }
        for sub in dirs
            .iter()
            .filter(|sub| parent_of(sub) == dir && !sub.is_empty())
        {
            let Some(sha) = computed.get(sub) else {
                continue;
            };
            let name = sub.rsplit(|byte| *byte == b'/').next().unwrap_or(sub);
            children.push((
                name.to_vec(),
                true,
                "040000".to_string(),
                "tree".to_string(),
                sha.clone(),
            ));
        }
        if children.is_empty() && !dir.is_empty() {
            continue;
        }
        children.sort_by_key(|child| tree_order_key(&child.0, child.1));
        let mut input = Vec::new();
        for (name, _, mode, kind, sha) in &children {
            input.extend_from_slice(mode.as_bytes());
            input.push(b' ');
            input.extend_from_slice(kind.as_bytes());
            input.push(b' ');
            input.extend_from_slice(sha.as_bytes());
            input.push(b'\t');
            input.extend_from_slice(name);
            input.push(0);
        }
        let sha = git_stdin_output(dest, &["mktree", "-z"], dest_whose, &input)
            .filter(|output| output.exit_code == 0)
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|sha| is_commit_id(sha))
            .ok_or_else(|| target_unreadable(new_folder))?;
        computed.insert(dir.to_vec(), sha);
    }
    computed
        .remove(&Vec::new())
        .ok_or_else(|| target_unreadable(new_folder))
}

fn parent_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(at) => &path[..at],
        None => b"",
    }
}

/// How deep a tree level sits: the root is 0, `sub` is 1. Levels build
/// deepest first, so every subtree exists before its parent names it.
fn dir_depth(dir: &[u8]) -> usize {
    if dir.is_empty() {
        0
    } else {
        dir.split(|byte| *byte == b'/').count()
    }
}

/// Git's tree order within one level: names byte-wise, a directory
/// comparing as its name with a trailing slash.
fn tree_order_key(name: &[u8], is_tree: bool) -> Vec<u8> {
    let mut key = name.to_vec();
    if is_tree {
        key.push(b'/');
    }
    key
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

    #[test]
    fn brk_tracked_file_to_dir_builds_no_duplicate_tree() {
        let (_root, old, new, _) = clones();
        std::fs::write(old.join("a"), "old\n").unwrap();
        said(&old, &["add", "a"]);
        said(&old, &["commit", "-qm", "add a"]);
        std::fs::remove_file(old.join("a")).unwrap();
        std::fs::create_dir(old.join("a")).unwrap();
        std::fs::write(old.join("a/inner.txt"), "inner\n").unwrap();
        let work = read(&old);
        let head = said(&old, &["rev-parse", "HEAD"]);
        fetch_objects(&new, &ctx().whose(&new), old.to_str().unwrap(), &head, ".").unwrap();
        let (sha, _) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().unwrap(),
            new.to_str().unwrap(),
            &head,
        )
        .unwrap();
        let tree = said(&new, &["ls-tree", &sha]);
        assert!(
            tree.lines()
                .any(|l| l.contains(" tree ") && l.ends_with("\ta")),
            "{tree}"
        );
        assert!(
            !tree
                .lines()
                .any(|l| l.contains(" blob ") && l.ends_with("\ta")),
            "{tree}"
        );
        assert_eq!(
            said(&new, &["show", &format!("{sha}:a/inner.txt")]),
            "inner"
        );
    }

    #[test]
    fn unfinished_builds_the_worktree_truth_on_the_old_head() {
        let (_root, old, new, _base) = clones();
        std::fs::write(old.join("README.md"), "base\nrepair\n").expect("write");
        said(&old, &["commit", "-qam", "repair"]);
        let head = said(&old, &["rev-parse", "HEAD"]);
        std::fs::write(old.join("README.md"), "base\nrepair\nmore\n").expect("write");
        std::fs::write(old.join("notes.txt"), "half\n").expect("write");
        let work = read(&old);
        assert!(work.uncommitted());
        let dest_whose = ctx().whose(&new);
        fetch_objects(&new, &dest_whose, old.to_str().expect("utf8"), &head, ".").expect("fetch");
        let (sha, skipped) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().expect("utf8"),
            new.to_str().expect("utf8"),
            &head,
        )
        .expect("builds");
        assert_eq!(skipped, 0);
        let parent = said(&new, &["rev-parse", &format!("{sha}^")]);
        assert_eq!(parent, head);
        let subject = said(&new, &["log", "-1", "--format=%s", &sha]);
        assert_eq!(subject, "unfinished work of w-old");
        let shown = said(&new, &["show", &format!("{sha}:notes.txt")]);
        assert_eq!(shown, "half");
        let shown = said(&new, &["show", &format!("{sha}:README.md")]);
        assert!(shown.contains("more"), "{shown}");
    }

    #[test]
    fn unfinished_keeps_executable_bit_symlink_and_deletion() {
        let (_root, old, new, _base) = clones();
        std::fs::write(old.join("run.sh"), "#!/bin/sh\n").expect("write");
        #[cfg(unix)]
        std::fs::set_permissions(
            old.join("run.sh"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .expect("chmod");
        #[cfg(unix)]
        std::os::unix::fs::symlink("README.md", old.join("link.md")).expect("symlink");
        std::fs::remove_file(old.join("README.md")).expect("remove");
        let work = read(&old);
        let head = said(&old, &["rev-parse", "HEAD"]);
        let dest_whose = ctx().whose(&new);
        fetch_objects(&new, &dest_whose, old.to_str().expect("utf8"), &head, ".").expect("fetch");
        let (sha, _) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().expect("utf8"),
            new.to_str().expect("utf8"),
            &head,
        )
        .expect("builds");
        let tree = said(&new, &["ls-tree", &sha]);
        #[cfg(unix)]
        assert!(
            tree.contains("100755 blob") && tree.contains("run.sh"),
            "{tree}"
        );
        #[cfg(unix)]
        assert!(
            tree.contains("120000 blob") && tree.contains("link.md"),
            "{tree}"
        );
        assert!(!tree.contains("README.md"), "{tree}");
    }

    #[cfg(unix)]
    #[test]
    fn unfinished_carries_non_utf8_names_byte_exact() {
        use std::os::unix::ffi::OsStrExt;
        let (_root, old, new, _base) = clones();
        let name = std::ffi::OsStr::from_bytes(b"latin-\xff.txt");
        std::fs::write(old.join(name), "half\n").expect("write");
        let work = read(&old);
        assert_eq!(work.untracked, vec![b"latin-\xff.txt".to_vec()]);
        let head = said(&old, &["rev-parse", "HEAD"]);
        let dest_whose = ctx().whose(&new);
        fetch_objects(&new, &dest_whose, old.to_str().expect("utf8"), &head, ".").expect("fetch");
        let (sha, _) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().expect("utf8"),
            new.to_str().expect("utf8"),
            &head,
        )
        .expect("builds");
        let argv = vec![
            "ls-tree".to_string(),
            "-z".to_string(),
            "--name-only".to_string(),
            sha.clone(),
        ];
        let output = git_out(&new, &argv, None, &dest_whose).expect("ls-tree");
        let needle = b"latin-\xff.txt";
        assert!(
            output.stdout.windows(needle.len()).any(|w| w == needle),
            "{:?}",
            output.stdout
        );
    }
}

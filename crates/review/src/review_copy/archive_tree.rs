use super::*;
pub(in super::super) fn tar_relative(name: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(name).ok()?;
    if text.starts_with('/') {
        return None;
    }
    // `:` and `\` are ordinary file-name characters on Linux (timestamps,
    // names grown on Windows); only Windows forbids them in a name.
    if cfg!(windows) && (text.contains('\\') || text.contains(':')) {
        return None;
    }
    let mut parts = Vec::new();
    for part in text.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || names_git_folder(part) {
            return None;
        }
        if cfg!(windows) && part.ends_with([' ', '.']) {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// `.git` as any file system might read it: any case, trailing dots and spaces, and
/// the short name Windows gives it.
fn names_git_folder(part: &str) -> bool {
    let plain = part.trim_end_matches([' ', '.']);
    plain.eq_ignore_ascii_case(".git") || plain.eq_ignore_ascii_case("git~1")
}

pub(super) fn resolve_commit_link(
    files: &BTreeSet<String>,
    dirs: &BTreeSet<String>,
    links: &BTreeMap<String, String>,
    link_dir: &str,
    target: &Path,
    src_root: &Path,
) -> Option<(String, bool)> {
    let resolve = |parent: &str, path: &Path| {
        let (candidate, crossed) = resolve_link_target(src_root, parent, path)?;
        crossed
            .iter()
            .all(|dir| dirs.contains(dir))
            .then_some(candidate)
    };
    let mut candidate = resolve(link_dir, target)?;
    for _ in 0..MAX_SYMLINK_HOPS {
        if candidate.split('/').any(|part| part == ".git") {
            return None;
        }
        if let Some(next) = links.get(&candidate) {
            candidate = resolve(&parent_of(&candidate), Path::new(next))?;
            continue;
        }
        let parts: Vec<&str> = candidate.split('/').collect();
        let mut advanced = false;
        for (index, _) in parts.iter().enumerate() {
            let prefix = parts[..=index].join("/");
            let Some(next) = links.get(&prefix) else {
                continue;
            };
            let rest = parts[index + 1..].join("/");
            let resolved = resolve(&parent_of(&prefix), Path::new(next))?;
            candidate = if rest.is_empty() {
                resolved
            } else {
                format!("{resolved}/{rest}")
            };
            advanced = true;
            break;
        }
        if !advanced {
            break;
        }
    }
    if candidate.split('/').any(|part| part == ".git") || links.contains_key(&candidate) {
        return None;
    }
    if files.contains(&candidate) {
        return Some((rebase_target(&candidate, link_dir), false));
    }
    if dirs.contains(&candidate) || is_dir_prefix(dirs, files, &candidate) {
        return Some((rebase_target(&candidate, link_dir), true));
    }
    None
}

pub(super) fn parent_of(relative: &str) -> String {
    match relative.rfind('/') {
        Some(index) => relative[..index].to_string(),
        None => String::new(),
    }
}

pub(super) fn is_dir_prefix(
    dirs: &BTreeSet<String>,
    files: &BTreeSet<String>,
    candidate: &str,
) -> bool {
    let prefix = format!("{candidate}/");
    dirs.iter().any(|dir| dir.starts_with(&prefix))
        || files.iter().any(|file| file.starts_with(&prefix))
}

pub(super) fn has_git_dir(fs: &dyn FilesystemPort, worktree: &Path) -> bool {
    let Ok(boundary) = acquire_directory(fs, worktree) else {
        return false;
    };
    // A linked seat carries its `.git` as a pointer file; the pointer itself
    // verifies when git runs below, against the seat's record value.
    let present = matches!(
        boundary.stat(Path::new(".git")),
        Ok(Some(identity)) if matches!(identity.kind, EntryKind::Directory | EntryKind::File)
    ) && boundary
        .read_link(Path::new(".git"))
        .is_ok_and(|link| link.is_none());
    let _ = boundary.close();
    present
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn materialize(
    fs: &dyn FilesystemPort,
    copies: &ReviewCopies,
    request: &CreateCopyRequest,
    work_canon: &Path,
    destination: (&Path, &EntryIdentity),
    oid: Option<&str>,
    instructions: &BaseInstructions,
    trust: &crate::review_repo::ReviewRepo,
    omitted: &std::cell::Cell<wefton_contracts::review_wait::HiddenFact>,
) -> Result<(u64, Vec<String>, Option<String>, from_git::Reservation), WeftonError> {
    let runner = copies._git.clone().ok_or_else(no_git_runner)?;
    if !has_git_dir(fs, &request.worktree) {
        return Err(not_git_worktree());
    }
    let whose = copies.seat_repo(work_canon);
    let commit = if let Some(oid) = oid {
        oid.to_owned()
    } else {
        match recorded_commit(copies, &request.task_id)? {
            Some(commit) => commit,
            None => worktree_head_git(runner.as_ref(), work_canon, &whose)?,
        }
    };
    let mut git = |args: &[&str],
                   input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
                   read: &mut wefton_execution_ports::process::GitReader<'_>| {
        streamed(runner.as_ref(), trust, args, input, read, &whose)
    };
    let (copied, skipped, withheld, reservation) = from_git::copy_commit(
        fs,
        &mut git,
        &from_git::Commit {
            oid: &commit,
            data_dir: &request.data_dir,
            source: work_canon,
        },
        destination,
        request.max_bytes,
        Some(instructions),
        false,
    )?;
    omitted.set(super::omit_sample(&withheld));
    Ok((copied, skipped, Some(commit), reservation))
}

#[cfg(windows)]
pub(crate) fn materialize_windows_candidate(
    fs: &dyn FilesystemPort,
    candidate: &WindowsReviewCandidate<'_>,
    repo: &dyn WindowsCandidateRepo,
    destination: (&Path, &EntryIdentity),
    (data_dir, max_bytes): (&Path, u64),
    instructions: &BaseInstructions,
    omitted: &std::cell::Cell<wefton_contracts::review_wait::HiddenFact>,
) -> Result<(u64, Vec<String>, Option<String>, from_git::Reservation), WeftonError> {
    candidate.require_tip(&repo.resolve_ref()?)?;
    let mut git = |args: &[&str],
                   input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
                   read: &mut wefton_execution_ports::process::GitReader<'_>| {
        let input = input
            .map(|input| {
                let mut bytes = Vec::new();
                input.read_to_end(&mut bytes).map(|_| bytes)
            })
            .transpose()
            .map_err(|_| archive_invalid())?;
        let out = repo.instruction_git(args, input.as_deref())?;
        read(&mut out.as_slice())
    };
    let (copied, skipped, withheld, reservation) = from_git::copy_commit(
        fs,
        &mut git,
        &from_git::Commit {
            oid: candidate.tip,
            data_dir,
            source: repo.source().0,
        },
        destination,
        max_bytes,
        Some(instructions),
        false,
    )?;
    candidate.require_tip(&repo.resolve_ref()?)?;
    omitted.set(super::omit_sample(&withheld));
    Ok((copied, skipped, Some(candidate.tip.into()), reservation))
}

fn collect_tree(
    boundary: &dyn FilesystemBoundary,
    out: &mut Vec<PathBuf>,
) -> Result<(), WeftonError> {
    let mut stack = vec![PathBuf::new()];
    let mut entries_left = MAX_PERMISSION_ENTRIES - out.len();
    let mut names_left = 16 * 1024 * 1024;
    while let Some(dir) = stack.pop() {
        let listing = boundary
            .list_entries_bounded(&dir, entries_left, names_left)
            .map_err(|error| {
                if error.code == ErrorCode::LimitExceeded {
                    readonly_failed()
                } else {
                    changed_source()
                }
            })?;
        entries_left -= listing.len();
        for listed in listing {
            names_left -= listed.name.as_os_str().as_encoded_bytes().len();
            let Some(leaf) = listed.name.file_name() else {
                return Err(changed_source());
            };
            let entry = super::super::boundary_child(&dir, leaf);
            if boundary
                .read_link(&entry)
                .map_err(|_| changed_source())?
                .is_some()
            {
                continue;
            }
            match boundary.stat(&entry) {
                Ok(Some(identity)) if identity.kind == EntryKind::Directory => {
                    out.push(entry.clone());
                    stack.push(entry);
                }
                Ok(Some(identity)) if identity.kind == EntryKind::File => {
                    out.push(entry);
                }
                _ => return Err(changed_source()),
            }
        }
    }
    Ok(())
}

pub(in super::super) fn clear_bound_read_only(
    fs: &dyn FilesystemPort,
    envelope: &Path,
    expected: Option<&EntryIdentity>,
) -> Result<(), WeftonError> {
    // Only Windows cannot delete what is marked read-only (a copy made by an
    // earlier version); elsewhere the removal empties the tree itself.
    if cfg!(not(windows)) {
        return Ok(());
    }
    let boundary = acquire_directory(fs, envelope)?;
    if expected.is_some_and(|expected| *expected != boundary.identity()) {
        boundary.close()?;
        return Err(changed_source());
    }
    let cleared = (|| {
        let mut entries = vec![PathBuf::new()];
        collect_tree(boundary.as_ref(), &mut entries)?;
        for (index, relative) in entries.iter().enumerate() {
            if let Err(error) = boundary.set_read_only(relative, false) {
                let name = relative.to_string_lossy().into_owned();
                let mut unrestored = 0_usize;
                for cleared in entries.iter().take(index) {
                    if boundary.set_read_only(cleared, true).is_err() {
                        unrestored += 1;
                    }
                }
                let mut failed = clear_failed(unrestored, &name);
                failed.details.insert(
                    "underlying".to_string(),
                    JsonValue::String(error.message.clone()),
                );
                return Err(failed);
            }
        }
        Ok(())
    })();
    let closed = boundary.close();
    cleared?;
    closed?;
    Ok(())
}

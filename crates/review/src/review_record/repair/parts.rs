use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn bounded_output(
    repo: &crate::review_repo::ReviewRepo,
    git: &dyn GitRunPort,
    args: &[&str],
    limit: usize,
) -> Result<Vec<u8>, String> {
    let output = git
        .run_git_with_timeout(
            repo.dir(),
            &repo.argv(args),
            &repo.env(),
            std::time::Duration::from_secs(60),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .map_err(|error| error.message)?;
    if output.exit_code != 0 || output.stdout.len() > limit {
        return Err("aggregate data could not be read within its limit".into());
    }
    Ok(output.stdout)
}

/// Build the aggregate in a disposable index. No reviewer copy is read here.
pub(in crate::review_record) fn aggregate(
    recorder: &ReviewRecorder,
    worker: &StoredRecord,
    task: &StoredRecord,
    reviewed: &str,
) -> Result<Export, String> {
    let settings = super::super::repair_settings(recorder._state.as_ref(), task)
        .map_err(|error| error.message)?;
    let max_files = settings.repair_files as usize;
    let max_lines = settings.repair_lines as usize;
    let entries = task
        .fields
        .get("reviewPartVerdicts")
        .and_then(as_object)
        .ok_or("missing part evidence")?;
    let state = crate::review::parts::parts_state(&task.fields).ok_or("invalid part manifest")?;
    if entries.len() != state.parts.len() {
        return Err("part evidence does not match the manifest".into());
    }
    let fs = recorder._state.filesystem();
    let root = fs.bound_data_root().map_err(|e| e.message)?;
    let guard = policy_for(&root).map_err(|e| e.message)?;
    let mut patches = Vec::new();
    let mut skipped = Export::NoCopy;
    for assigned in &state.parts {
        let part = &assigned.part;
        let value = entries.get(part).ok_or("missing part verdict")?;
        let entry = as_object(value).ok_or("invalid part evidence")?;
        let evidence = entry
            .get("repairEvidence")
            .and_then(as_object)
            .ok_or("missing repair evidence")?;
        if let Some(JsonValue::String(reason)) = evidence.get("repairRefused") {
            if reason == "infrastructure" {
                return Err(format!(
                    "part {part} repair export infrastructure unavailable"
                ));
            }
            skipped = Export::Refused(refusal_from(reason).ok_or("invalid / 無效")?);
            continue;
        }
        if let Some(repair) = evidence.get("repair").and_then(as_object) {
            if str_of(repair, POLICY) != guard.policy_fingerprint() {
                return Err(format!(
                    "part {part} needs a new review after a red-list.txt change"
                ));
            }
            let diff = str_of(repair, "diff");
            if diff.is_empty()
                || diff.len() > patch_max_bytes()
                || sha256_hex(diff.as_bytes()) != str_of(repair, "diffSha256")
            {
                return Err(format!("part {part} repair hash or size is invalid"));
            }
            patches.push((part.as_str(), diff));
        } else if !matches!(evidence.get("patchSkip"), Some(JsonValue::String(skip)) if matches!(skip.as_str(), "pass" | "no_copy" | "unchanged" | "read_only"))
        {
            return Err(format!("part {part} has invalid repair evidence"));
        }
    }
    if patches.is_empty() {
        return Ok(skipped);
    }
    let mut touched: BTreeMap<(String, usize), String> = BTreeMap::new();
    let mut paths = BTreeSet::new();
    for (part, diff) in &patches {
        let mut path = String::new();
        let mut line = 0usize;
        let mut changed = None;
        let mut part_paths = BTreeSet::new();
        for row in diff.lines() {
            if let Some(name) = row.strip_prefix("--- a/") {
                if !safe_path(name) {
                    return Err(format!("part {part}: invalid path"));
                }
                path = name.into();
                paths.insert(path.clone());
                part_paths.insert(path.clone());
            } else if let Some(header) = row.strip_prefix("@@ -") {
                let first = header.split([',', ' ']).next().unwrap_or("");
                line = first
                    .parse()
                    .map_err(|_| format!("part {part}: invalid hunk"))?;
                changed = None;
            } else if row.starts_with('-') && !row.starts_with("--- ") {
                let at = line.saturating_mul(2);
                changed.get_or_insert(at);
                if let Some(previous) = touched.insert((path.clone(), at), (*part).into())
                    && previous != *part
                {
                    return Err(format!(
                        "part {previous} file {path} conflicts with part {part} file {path}"
                    ));
                }
                line = line.saturating_add(1);
            } else if row.starts_with('+') && !row.starts_with("+++ ") {
                let at = changed.unwrap_or(line.saturating_mul(2).saturating_sub(1));
                if let Some(previous) = touched.insert((path.clone(), at), (*part).into())
                    && previous != *part
                {
                    return Err(format!(
                        "part {previous} file {path} conflicts with part {part} file {path}"
                    ));
                }
            } else if row.starts_with(' ') {
                line = line.saturating_add(1);
                changed = None;
            }
        }
        if part_paths.is_empty() || part_paths.len() > max_files {
            return Err(format!("part {part} exceeds repair file limit"));
        }
    }
    let git = recorder
        ._copies
        ._git
        .as_ref()
        .ok_or("review git unavailable")?;
    let worker = crate::review_assign::lifecycle::worker_worktree(&worker.fields)
        .ok_or("worker worktree unavailable")?;
    if paths
        .iter()
        .any(|path| is_protected(&guard, worker, path).is_some())
    {
        return Err("a part repairs a protected path".into());
    }
    let trust =
        crate::review_repo::ScopedReviewRepo::create_with_git(git.as_ref(), fs, &root, worker)
            .map_err(|e| e.message)?;
    let repo = trust.repo();
    let run = |args: &[&str], input: Option<&[u8]>| {
        repo.output(git.as_ref(), args, input)
            .map_err(|e| e.message)
    };
    run(&["read-tree", reviewed], None)?;
    for (index, (part, diff)) in patches.iter().enumerate() {
        if run(
            &["apply", "--cached", "--check", "--whitespace=nowarn", "-"],
            Some(diff.as_bytes()),
        )
        .is_err()
        {
            let previous = if index == 0 {
                patches.get(1).map_or(*part, |p| p.0)
            } else {
                patches[index - 1].0
            };
            return Err(format!(
                "part {previous} and part {part} have repairs that do not apply (files: {})",
                paths.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        run(
            &["apply", "--cached", "--whitespace=nowarn", "-"],
            Some(diff.as_bytes()),
        )?;
    }
    let bytes = bounded_output(
        repo,
        git.as_ref(),
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            reviewed,
            "--",
        ],
        patch_max_bytes() * crate::review::parts::MAX_PARTS,
    )?;
    let diff = String::from_utf8(bytes).map_err(|_| "invalid aggregate diff")?;
    if paths.len() > max_files * crate::review::parts::MAX_PARTS {
        return Err("aggregate exceeds repair file limit".into());
    }
    let mut files = Vec::new();
    let mut changed_lines = 0;
    for path in paths {
        let before = format!("{reviewed}:{path}");
        let after = format!(":{path}");
        let old = bounded_output(
            repo,
            git.as_ref(),
            &["cat-file", "blob", &before],
            FILE_MAX_BYTES,
        )?;
        let new = bounded_output(
            repo,
            git.as_ref(),
            &["cat-file", "blob", &after],
            FILE_MAX_BYTES,
        )?;
        let old_text = std::str::from_utf8(&old).map_err(|_| "invalid base text")?;
        let new_text = std::str::from_utf8(&new).map_err(|_| "invalid repaired text")?;
        let file_diff = unified_diff(
            &path,
            old_text,
            new_text,
            2 * max_lines * crate::review::parts::MAX_PARTS + 1,
        )
        .ok_or("aggregate exceeds repair line limit")?;
        changed_lines += file_diff.changed_lines;
        if changed_lines > max_lines * crate::review::parts::MAX_PARTS {
            return Err("aggregate exceeds repair line limit".into());
        }
        files.push(RepairFile {
            path,
            before_sha256: sha256_hex(&old),
            after_sha256: sha256_hex(&new),
            changed_lines: file_diff.changed_lines,
        });
    }
    Ok(Export::Repair(Repair {
        policy: guard.policy_fingerprint().into(),
        diff_sha256: sha256_hex(diff.as_bytes()),
        diff,
        files,
        changed_lines,
    }))
}

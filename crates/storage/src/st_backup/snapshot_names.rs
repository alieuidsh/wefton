/// State that stays on this machine and never enters a backup: rotated audit logs
/// from before the release and the pre-upgrade copies beside the store (the live
/// database is what the backup snapshots).
pub(crate) fn backup_leaves_local(top: &str) -> bool {
    is_rotated_audit(top) || top.starts_with("wefton.db.pre-upgrade-")
}

/// `audit-<middle>.log[.gz]`, never `audit.log` itself and never the segments index.
fn is_rotated_audit(top: &str) -> bool {
    top.strip_prefix("audit-").is_some_and(|rest| {
        !rest.is_empty()
            && (rest.ends_with(".log") || rest.ends_with(".log.gz") || rest.ends_with(".jsonl.gz"))
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    })
}

/// A state folder the backup walks into: every state folder but the two with their
/// own readers (`projects` gives database snapshots, `audit-segments` sealed files).
fn is_walked_state_dir(top: &str) -> bool {
    top != "projects"
        && top != "audit-segments"
        && wefton_foundation::data_layout::is_state_dir(top)
}

fn is_safe_walk_part(part: &str) -> bool {
    !part.is_empty() && part.len() <= 255 && part != "." && part != ".."
}

pub(crate) fn is_snapshot_payload_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if name.contains('\\') {
        return false;
    }
    if name.starts_with('/') {
        return false;
    }
    let mut parts: Vec<&str> = name.split(['/', '\\']).collect();
    if parts.iter().any(|part| *part == "." || *part == "..") {
        return false;
    }
    if is_transient_snapshot_name(name) {
        return false;
    }
    if !is_checkout_file(name)
        && let Some(base) = parts.last_mut()
    {
        *base = snapshot_payload_basename(base);
    }
    match parts.as_slice() {
        [base] => is_top_level_snapshot_name(base),
        ["audit-segments", base] => is_sealed_segment_basename(base),
        ["runtimes", base] => is_runtime_list_basename(base),
        ["", base] => is_top_level_snapshot_name(base),
        ["audit-segments", ".", base] => is_sealed_segment_basename(base),
        ["audit-segments", "..", base] => is_sealed_segment_basename(base),
        [top, rest @ ..] => {
            is_walked_state_dir(top)
                && rest.len() < 16
                && name.len() <= 1024
                && rest.iter().all(|part| is_safe_walk_part(part))
        }
        _ => false,
    }
}

/// Files in a seat's checkout are project content. Names like Cargo.lock
/// and fixtures ending in .new are ordinary files there, even before commit.
fn is_checkout_file(name: &str) -> bool {
    name.starts_with("worktrees/")
        && name.split('/').nth(3).is_some()
        && !super::create_snapshot::regenerable_backup_path(name)
}

pub(super) fn is_transient_snapshot_name(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.ends_with("-wal")
        || base.ends_with("-shm")
        || base.contains(".restore-aside")
        || (!is_checkout_file(name)
            && (base.ends_with(".lock")
                || base.ends_with(".tmp")
                || base.ends_with(".new")
                || base.ends_with(".cut")))
}

fn snapshot_payload_basename(base: &str) -> &str {
    let base = base
        .split_once(".restore-aside")
        .map_or(base, |(base, _)| base);
    ["-wal", "-shm", ".lock", ".tmp"]
        .iter()
        .find_map(|suffix| base.strip_suffix(suffix))
        .unwrap_or(base)
}

fn is_top_level_snapshot_name(base: &str) -> bool {
    if base == "state.sqlite"
        || base == ".wefton-made"
        || base == "sandbox.json"
        || base == "red-list.txt"
        || base == wefton_foundation::AUDIT_LOG_FILE
        || base == wefton_foundation::LEGACY_AUDIT_LOG_FILE
        || base == "audit-segments.json"
        || is_project_snapshot_name(base)
    {
        return true;
    }
    // Every other State file from the one class table (admissions, usage, optimizer,
    // model choices, ...), except what the backup never emits under its own name: the
    // database itself (snapshotted as `state.sqlite`) and machine-local State.
    if base == "wefton.db" || backup_leaves_local(base) {
        return false;
    }
    matches!(
        wefton_foundation::data_layout::class(base),
        wefton_foundation::data_layout::Class::State
    ) && !wefton_foundation::data_layout::is_state_dir(base)
}

fn is_project_snapshot_name(base: &str) -> bool {
    base.strip_prefix("project-")
        .and_then(|rest| rest.strip_suffix(".sqlite"))
        .is_some_and(|id| wefton_foundation::core_ids::validate_id(id).is_ok())
}

fn is_runtime_list_basename(base: &str) -> bool {
    base == "runtime-list.json" || base == "runtime-list.seq"
}

fn is_sealed_segment_basename(base: &str) -> bool {
    let Some(numbered) = base.strip_prefix("audit-") else {
        return false;
    };
    let numbered = numbered
        .strip_suffix(".log")
        .or_else(|| numbered.strip_suffix(".jsonl"));
    let Some(numbered) = numbered else {
        return false;
    };
    let Some((first, last)) = numbered.split_once('-') else {
        return false;
    };
    if first.is_empty()
        || last.is_empty()
        || !first.bytes().all(|byte| byte.is_ascii_digit())
        || !last.bytes().all(|byte| byte.is_ascii_digit())
    {
        return false;
    }
    let (Ok(first), Ok(last)) = (first.parse::<u64>(), last.parse::<u64>()) else {
        return false;
    };
    first >= 1 && first <= last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_names_take_state_and_refuse_the_rest() {
        for name in [
            "state.sqlite",
            "project-proj_0123456789abcdef0123456789abcdef.sqlite",
            ".wefton-made",
            "audit.log",
            "audit.jsonl",
            "audit-segments.json",
            "audit-segments/audit-1-2.log",
            "sandbox.json",
            "red-list.txt",
            "runtimes/runtime-list.json",
            "runtimes/runtime-list.seq",
            "optimizer.json",
            "usage.json",
            "local-admissions.json",
            ".acp-model-agent_1",
            "budget/2026.json",
            "usage/a/b/c.json",
            "spaces/s/x",
        ] {
            assert!(is_snapshot_payload_name(name), "{name}");
        }
        for name in [
            "",
            "manifest.json",
            "wefton.db",
            "secret.key",
            "credentials/k",
            "mine.txt",
            "installed",
            "audit-9-99.log",
            "audit-9-99.log.gz",
            "wefton.db.pre-upgrade-3-to-4-1-1.sqlite",
            "wefton.db-wal",
            "usage.json.tmp",
            "usage.lock",
            "budget/x.lock",
            "projects/p1/wefton.db",
            "audit-segments/audit-2-1.log",
            "audit-segments/notes.txt",
            "runtimes/fetched.bin",
            "../escape",
            "budget/../../escape",
            "budget//x",
            "a\\b",
        ] {
            assert!(!is_snapshot_payload_name(name), "{name}");
        }
        assert!(backup_leaves_local("audit-9-99.log"));
        assert!(!backup_leaves_local("audit.log"));
        assert!(!backup_leaves_local("audit-segments.json"));
    }
}

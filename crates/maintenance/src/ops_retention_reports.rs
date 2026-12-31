use super::*;
pub(in crate::ops_retention_data) const REPORT_CLASS_RULES: [(&str, &str, &str); 2] = [
    ("reports", "reports_days", "reports_max_mb"),
    (
        "review_copies_retained",
        "review_copies_retained_days",
        "review_copies_retained_max_mb",
    ),
];

pub(in crate::ops_retention_data) struct ReportFile {
    pub path: PathBuf,
    pub class: &'static str,
    pub size: u64,
    pub modified: SystemTime,
    pub identity: EntryIdentity,
    pub directory: bool,

    pub contains_symlinks: bool,
}

pub(super) fn single_component(value: &str) -> bool {
    !value.contains(['/', '\\', ':', '\0'])
        && matches!(
            Path::new(value).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
}

fn is_symlink(boundary: &dyn FilesystemBoundary, path: &Path) -> bool {
    boundary.read_link(path).ok().flatten().is_some()
}

fn stat_present(
    boundary: &dyn FilesystemBoundary,
    kept: &mut Tally,
    class: &str,
    path: &Path,
) -> Result<Option<EntryIdentity>, WeftonError> {
    match boundary.stat(path) {
        Ok(present) => Ok(present),
        Err(_) => {
            bump(kept, class, 1)?;
            Ok(None)
        }
    }
}

fn inspect_file(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &DataRetentionRequest,
    path: &Path,
) -> Result<(SystemTime, u64), WeftonError> {
    let (stat, length) = state
        .filesystem()
        .entry_stat_with_len(&request.data_dir.join(path))
        .map_err(|_| unavailable("retention_path_invalid"))?;
    if stat.link_count != 1 {
        return Err(unavailable("retention_path_invalid"));
    }
    Ok((stat.modified, length))
}

pub(in crate::ops_retention_data) fn report_unchanged(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &DataRetentionRequest,
    file: &ReportFile,
    boundary: &dyn FilesystemBoundary,
) -> Result<bool, WeftonError> {
    if file.directory {
        let current = scan_retained_dir(
            state,
            boundary,
            request,
            file.class,
            &file.path,
            &file.identity,
        )?;
        return Ok(current.is_some_and(|now| {
            now.modified == file.modified
                && now.size == file.size
                && now.contains_symlinks == file.contains_symlinks
        }));
    }
    Ok(inspect_file(state, request, &file.path)
        .is_ok_and(|(modified, size)| modified == file.modified && size == file.size))
}

fn scan_report_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    class: &'static str,
    root: &Path,
    project_scoped: bool,
    kept: &mut Tally,
) -> Result<Vec<ReportFile>, WeftonError> {
    let root = root.to_path_buf();
    if boundary.stat(&root)?.is_none() {
        return Ok(Vec::new());
    }
    if project_scoped {
        if !single_component(&request.project.id) {
            return Err(unavailable("retention_path_invalid"));
        }

        return scan_reports(state, boundary, request, class, &root, kept);
    }
    let mut items = Vec::new();
    let names = super::manual_names(boundary, &root)?;
    for name in names {
        if !matches!(
            name.components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ) {
            return Err(unavailable("retention_path_invalid"));
        }
        let path = root.join(&name);
        if is_symlink(boundary, &path) {
            bump(kept, class, 1)?;
            continue;
        }
        let Some(identity) = stat_present(boundary, kept, class, &path)? else {
            continue;
        };
        if identity.kind == EntryKind::File {
            let (modified, size) = match inspect_file(state, request, &path) {
                Ok(measured) => measured,
                Err(_) => {
                    bump(kept, class, 1)?;
                    continue;
                }
            };
            if stat_present(boundary, kept, class, &path)? != Some(identity.clone()) {
                bump(kept, class, 1)?;
                continue;
            }
            items.push(ReportFile {
                path,
                class,
                size,
                modified,
                identity,
                directory: false,
                contains_symlinks: false,
            });
            continue;
        }
        if identity.kind != EntryKind::Directory {
            continue;
        }
        let Some(entry) = scan_retained_dir(state, boundary, request, class, &path, &identity)?
        else {
            bump(kept, class, 1)?;
            continue;
        };
        items.push(entry);
    }
    Ok(items)
}

fn scan_reports(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    class: &'static str,
    root: &Path,
    kept: &mut Tally,
) -> Result<Vec<ReportFile>, WeftonError> {
    let mut items = Vec::new();
    let names = super::manual_names(boundary, root)?;
    for name in names {
        if !matches!(
            name.components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ) {
            return Err(unavailable("retention_path_invalid"));
        }
        let path = root.join(&name);
        if is_symlink(boundary, &path) {
            bump(kept, class, 1)?;
            continue;
        }
        let Some(identity) = stat_present(boundary, kept, class, &path)? else {
            continue;
        };
        if identity.kind == EntryKind::Directory {
            let files = super::manual_names(boundary, &path)?;
            for file in files {
                if !matches!(
                    file.components().collect::<Vec<_>>().as_slice(),
                    [Component::Normal(_)]
                ) {
                    return Err(unavailable("retention_path_invalid"));
                }
                let child = path.join(&file);
                if is_symlink(boundary, &child) {
                    bump(kept, class, 1)?;
                    continue;
                }
                let Some(child_identity) = stat_present(boundary, kept, class, &child)? else {
                    continue;
                };
                if child_identity.kind != EntryKind::File {
                    continue;
                }
                if !file.to_str().is_some_and(|text| text.ends_with(".md")) {
                    continue;
                }
                if let Some(item) = inventory_report_file(
                    state,
                    request,
                    boundary,
                    kept,
                    class,
                    &child,
                    &child_identity,
                )? {
                    items.push(item);
                }
            }
            continue;
        }
        if identity.kind != EntryKind::File {
            continue;
        }
        if !name.to_str().is_some_and(|text| text.ends_with(".md")) {
            continue;
        }
        if let Some(item) =
            inventory_report_file(state, request, boundary, kept, class, &path, &identity)?
        {
            items.push(item);
        }
    }
    Ok(items)
}

fn inventory_report_file(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &DataRetentionRequest,
    boundary: &dyn FilesystemBoundary,
    kept: &mut Tally,
    class: &'static str,
    path: &Path,
    identity: &EntryIdentity,
) -> Result<Option<ReportFile>, WeftonError> {
    let (modified, size) = match inspect_file(state, request, path) {
        Ok(measured) => measured,
        Err(_) => {
            bump(kept, class, 1)?;
            return Ok(None);
        }
    };
    if stat_present(boundary, kept, class, path)? != Some(identity.clone()) {
        bump(kept, class, 1)?;
        return Ok(None);
    }
    Ok(Some(ReportFile {
        path: path.to_path_buf(),
        class,
        size,
        modified,
        identity: identity.clone(),
        directory: false,
        contains_symlinks: false,
    }))
}

fn scan_retained_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    class: &'static str,
    path: &Path,
    identity: &EntryIdentity,
) -> Result<Option<ReportFile>, WeftonError> {
    let mut stack = vec![path.to_path_buf()];
    let mut size = 0_u64;
    let mut modified = Some(identity.birth_time);
    let mut contains_symlinks = false;
    let mut remaining = 131_072usize;
    while let Some(dir) = stack.pop() {
        let names = super::manual_names(boundary, &dir)?;
        remaining = remaining
            .checked_sub(names.len())
            .ok_or_else(|| unavailable("retention_report_scan_limit"))?;
        for name in names {
            if !matches!(
                name.components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            ) {
                return Err(unavailable("retention_path_invalid"));
            }
            let child = dir.join(&name);

            if is_symlink(boundary, &child) {
                contains_symlinks = true;
                continue;
            }
            let child_identity = match boundary.stat(&child) {
                Ok(Some(identity)) => identity,

                Ok(None) => continue,
                Err(_) => return Ok(None),
            };
            if child_identity.kind == EntryKind::Directory {
                stack.push(child);
                continue;
            }
            if child_identity.kind != EntryKind::File {
                continue;
            }
            let Ok((child_modified, child_size)) = inspect_file(state, request, &child) else {
                return Ok(None);
            };
            size = size
                .checked_add(child_size)
                .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
            modified = modified.map(|seen| seen.max(child_modified));
        }
    }
    let Some(modified) = modified else {
        return Ok(None);
    };
    if !matches!(boundary.stat(path), Ok(current) if current == Some(identity.clone())) {
        return Ok(None);
    }
    Ok(Some(ReportFile {
        path: path.to_path_buf(),
        class,
        size,
        modified,
        identity: identity.clone(),
        directory: true,
        contains_symlinks,
    }))
}

fn report_owner(path: &Path) -> Option<&str> {
    let mut parts = path.components();
    if parts.next()?.as_os_str() != "reports" {
        return None;
    }
    let owner = parts.next()?.as_os_str().to_str()?;
    parts.next()?;
    Some(owner)
}

fn stored_reports_days(fields: &BTreeMap<String, JsonValue>) -> Option<u64> {
    let JsonValue::Object(policy) = fields.get("policy")? else {
        return None;
    };
    let limits = policy
        .get("limits")
        .cloned()
        .unwrap_or_else(|| JsonValue::Object(policy.clone()));
    let JsonValue::Object(effective) =
        wefton_policy_rules::policy_limits::retention_limits_of(&limits).ok()?
    else {
        return None;
    };
    match effective.get("reports_days") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) if (1..=36_500).contains(value) => {
            Some(*value)
        }
        Some(JsonValue::Number(JsonNumber::Signed(value))) if (1..=36_500_i64).contains(value) => {
            u64::try_from(*value).ok()
        }
        _ => None,
    }
}

fn owner_reports_days(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &DataRetentionRequest,
    initiating_days: u64,
) -> Result<BTreeMap<String, u64>, WeftonError> {
    let mut days = BTreeMap::from([(request.project.id.clone(), initiating_days)]);
    let wefton_state_ports::store::Bounded::Complete(records) =
        state
            .store()
            .list_bounded("projects", &|_| true, 32_768, 32_768)?
    else {
        return Err(unavailable("report_owner_limit"));
    };
    {
        for record in records {
            if let Some(owner_days) = stored_reports_days(&record.fields) {
                days.entry(record.id).or_insert(owner_days);
            }
        }
    }
    Ok(days)
}

pub(in crate::ops_retention_data) fn report_candidates(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
) -> Result<(Vec<ReportFile>, Tally, u64), WeftonError> {
    let mut selected = Vec::new();
    let mut kept = Tally::new();
    let mut unknown_owner: u64 = 0;
    for (class, days_key, mb_key) in REPORT_CLASS_RULES {
        let days = limit_for_key(request, days_key)?;
        let cap_mb = limit_for_key(request, mb_key)?;
        let cap = cap_mb
            .checked_mul(1024 * 1024)
            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
        let cutoff = request
            .now
            .checked_sub(Duration::from_secs(days * 86_400))
            .ok_or_else(|| unavailable("retention_time_out_of_range"))?;

        let owner_days = if class == "reports" {
            owner_reports_days(state, request, days)?
        } else {
            BTreeMap::new()
        };
        let root = if class == "reports" {
            Path::new("reports").to_path_buf()
        } else {
            Path::new("review-copies-retained").to_path_buf()
        };
        let items = scan_report_dir(
            state,
            boundary,
            request,
            class,
            &root,
            class == "reports",
            &mut kept,
        )?;
        let mut survivors = Vec::new();
        for item in items {
            let expired = if class == "reports" {
                let owner = report_owner(&item.path);
                match owner.and_then(|owner| owner_days.get(owner)).copied() {
                    Some(limit_days) => match request
                        .now
                        .checked_sub(Duration::from_secs(limit_days * 86_400))
                    {
                        Some(owner_cutoff) => item.modified < owner_cutoff,
                        None => false,
                    },
                    None => {
                        unknown_owner = unknown_owner
                            .checked_add(1)
                            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
                        false
                    }
                }
            } else {
                item.modified < cutoff
            };
            if expired {
                selected.push(item);
            } else {
                survivors.push(item);
            }
        }
        survivors.sort_by(|left, right| {
            left.modified
                .cmp(&right.modified)
                .then_with(|| left.path.cmp(&right.path))
        });
        let mut total: u64 = 0;
        for item in &survivors {
            total = total
                .checked_add(item.size)
                .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
        }
        let mut rest = Vec::new();
        for item in survivors {
            let over = total > cap;
            if over {
                total = total.saturating_sub(item.size);
                selected.push(item);
            } else {
                rest.push(item);
            }
        }
        if !rest.is_empty() {
            let count = u64::try_from(rest.len())
                .map_err(|_| unavailable("retention_count_out_of_range"))?;
            bump(&mut kept, class, count)?;
        }
    }
    Ok((selected, kept, unknown_owner))
}

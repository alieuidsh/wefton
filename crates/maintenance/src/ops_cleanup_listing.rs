use super::*;

fn local_backend(boundary: &dyn FilesystemBoundary) -> bool {
    // Match the local sandbox selection only. Any ambiguous configuration
    // or unreadable container inventory defers cleanup.
    let Ok(bytes) = boundary.read_bounded(Path::new("sandbox.json"), 65537) else {
        return false;
    };
    if bytes.len() > 65536 {
        return false;
    }
    let Ok(config) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    cfg!(target_os = "linux")
        && config["kind"] == "container"
        && config["runtime"] == "bubblewrap"
        && config["backend"] == "bubblewrap"
}

pub(super) fn container_holds(
    boundary: &dyn FilesystemBoundary,
    has_engine: bool,
) -> (bool, std::collections::BTreeSet<String>) {
    let mut recorded_agents = std::collections::BTreeSet::new();
    let records_dir = Path::new("sandbox-hosts/containers");
    let mut records_unknown = false;
    match boundary.list(records_dir) {
        Ok(files) => {
            for file in files {
                if file.extension() != Some(std::ffi::OsStr::new("json")) {
                    continue;
                }
                let Some(path) = child_path(records_dir, &file) else {
                    records_unknown = true;
                    continue;
                };
                match boundary
                    .read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                {
                    Some(record) => {
                        if let (Some(agent), Some(host)) = (
                            record.get("agentId").and_then(|v| v.as_str()),
                            record.get("hostHash").and_then(|v| v.as_str()),
                        ) && valid_agent_id(agent)
                            && host.len() == 8
                            && host
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                        {
                            recorded_agents.insert(agent.to_string());
                        } else {
                            records_unknown = true;
                        }
                    }
                    None => records_unknown = true,
                }
            }
        }
        Err(error) => records_unknown = error.code != ErrorCode::NotFound,
    }
    let unknown = records_unknown || (has_engine && !local_backend(boundary));
    (unknown, recorded_agents)
}

pub fn list_retired_leftovers(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _engine: Option<&dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _query: &crate::ops_cleanup::LeftoverQuery,
) -> Result<crate::ops_cleanup::LeftoverListing, wefton_foundation::core_error::WeftonError> {
    let projects = _state.store().list("projects", &|_| true)?;
    if let Some(id) = &_query.project_id
        && !projects.iter().any(|p| &p.id == id)
    {
        return Err(cleanup_error(
            ErrorCode::NotFound,
            "project not found",
            "project_not_found",
        ));
    }
    let all = agent_rows(_state, _query.project_id.as_deref())?;
    let retired: Vec<_> = all.iter().filter(|a| in_scope(a, _query)).collect();
    let mut listing = LeftoverListing {
        data_dir: _query.data_dir.clone(),
        project_id: _query.project_id.clone(),
        agents: Vec::new(),
        leftovers: Vec::new(),
        skipped: Vec::new(),
        volumes_checked: false,
        totals: LeftoverTotals { count: 0, bytes: 0 },
    };
    if !_state.filesystem().readable_dir(&_query.data_dir)? {
        return Ok(listing);
    }
    let boundary = match open_boundary(_state, &_query.data_dir) {
        Ok(boundary) => boundary,
        Err(error) if error.code == ErrorCode::Unsupported => return Ok(listing),
        Err(error) => return Err(error),
    };

    let (unknown, recorded_agents) = container_holds(&*boundary, _engine.is_some());
    if _query.kinds.contains(&LeftoverKind::State) {
        let root = Path::new("plugin-state");
        for runtime in boundary.list(root).unwrap_or_default() {
            let Some(runtime) = child_path(root, &runtime) else {
                continue;
            };
            if !matches!(boundary.stat(&runtime), Ok(Some(i)) if i.kind == EntryKind::Directory) {
                continue;
            }
            for child in boundary.list(&runtime).unwrap_or_default() {
                let Some(path) = child_path(&runtime, &child) else {
                    continue;
                };
                let Some(id) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !valid_agent_id(id) {
                    continue;
                }
                let owner = all.iter().find(|a| a.id == id);
                if owner.is_some_and(|a| !in_scope(a, _query)) {
                    continue;
                }
                let mut item = blank_item(LeftoverKind::State, owner);
                item.agent_id = Some(id.to_string());
                item.runtime = runtime
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::to_string);
                item.path = Some(_query.data_dir.join(&path));
                let reason = if owner.is_none() {
                    if _query.project_id.is_some() || _query.agent_ids.is_some() {
                        continue;
                    }
                    Some(CleanupSkipReason::NotOwnedByRetiredAgent)
                } else if owner.is_some_and(|a| {
                    matches!(a.fields.get("keepState"), Some(JsonValue::Bool(true)))
                }) {
                    Some(CleanupSkipReason::KeepState)
                } else if !safe_directory(_state, &*boundary, &_query.data_dir, &path) {
                    Some(CleanupSkipReason::OutsideDataDir)
                } else if !matches!(boundary.stat(&path), Ok(Some(i)) if i.kind == EntryKind::Directory)
                {
                    Some(CleanupSkipReason::NotAFolder)
                } else if unknown || recorded_agents.contains(id) {
                    Some(CleanupSkipReason::UnknownContainerState)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    listing.skipped.push(SkippedLeftover { item, reason });
                } else {
                    item.bytes = Some(tree_bytes(_state, &*boundary, &_query.data_dir, &path)?);
                    listing.leftovers.push(item);
                }
            }
        }
    }
    if _query.kinds.contains(&LeftoverKind::Worktree) {
        for agent in &retired {
            let Some(path) = text(agent, "worktree")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
            else {
                continue;
            };
            if let Some(item) = listing.leftovers.iter_mut().find(|i| {
                i.kind == LeftoverKind::Worktree
                    && i.path
                        .as_ref()
                        .is_some_and(|p| same_resolved(_state, p, &path))
            }) {
                item.agent_ids.push(agent.id.clone());
                continue;
            }
            if !_state.filesystem().readable_dir(&path).unwrap_or(false) {
                continue;
            }
            let mut item = blank_item(LeftoverKind::Worktree, Some(agent));
            item.path = Some(path.clone());
            item.agent_ids.push(agent.id.clone());
            let others: Vec<_> = all
                .iter()
                .filter(|a| {
                    a.id != agent.id
                        && text(a, "worktree")
                            .is_some_and(|p| same_resolved(_state, Path::new(p), &path))
                })
                .collect();
            let repo = projects
                .iter()
                .find(|p| Some(p.id.as_str()) == text(agent, "projectId"))
                .and_then(|p| text(p, "repo"))
                .filter(|r| !r.is_empty());
            let reason = if others.iter().any(|a| text(a, "status") != Some("RETIRED")) {
                Some(CleanupSkipReason::SharedWithLiveAgent)
            } else if unknown
                || recorded_agents.contains(&agent.id)
                || others.iter().any(|a| recorded_agents.contains(&a.id))
            {
                Some(CleanupSkipReason::UnknownContainerState)
            } else if repo.is_none() {
                Some(CleanupSkipReason::NoProjectRepo)
            } else if repo.is_some_and(|r| same_resolved(_state, Path::new(r), &path)) {
                Some(CleanupSkipReason::ProjectRepo)
            } else if !inside_writer_worktree_roots(
                _state,
                &path,
                &_query.data_dir,
                text(agent, "projectId"),
            ) {
                Some(if others.is_empty() {
                    CleanupSkipReason::OutsideDataDir
                } else {
                    CleanupSkipReason::SharedOutsideDataDir
                })
            } else {
                None
            };
            if let Some(reason) = reason {
                listing.skipped.push(SkippedLeftover { item, reason });
                continue;
            }
            match _state
                .filesystem()
                .real_path(Path::new("."))
                .and_then(|root| {
                    let whose = whose_for_leftover(&path, repo);
                    git_output_at(_process, &root, &path, &["status", "--porcelain"], &whose)
                }) {
                Ok(output) => {
                    item.repo = repo.map(str::to_string);
                    item.dirty = Some(!output.trim().is_empty());
                    listing.leftovers.push(item);
                }
                Err(error) if wefton_execution_ports::process::is_spawn_uncertain(&error) => {
                    return Err(error);
                }
                Err(_) => listing.skipped.push(SkippedLeftover {
                    item,
                    reason: CleanupSkipReason::NotAGitWorktree,
                }),
            }
        }
    }
    listing.agents = retired
        .iter()
        .filter(|a| {
            listing
                .leftovers
                .iter()
                .chain(listing.skipped.iter().map(|s| &s.item))
                .any(|i| i.agent_id.as_ref() == Some(&a.id))
        })
        .map(|a| RetiredAgentLabel {
            agent_id: a.id.clone(),
            agent_name: text(a, "name").map(str::to_string),
            project_id: text(a, "projectId").map(str::to_string),
            runtime: text(a, "runtimePluginId").map(str::to_string),
            retired_at: text(a, "retiredAt").map(str::to_string),
        })
        .collect();
    listing.totals.count = listing.leftovers.len() as u64;
    for item in &listing.leftovers {
        listing.totals.bytes = listing
            .totals
            .bytes
            .checked_add(item.bytes.unwrap_or(0))
            .ok_or_else(size_overflow)?;
    }
    boundary.close()?;
    Ok(listing)
}

fn tree_bytes(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    path: &Path,
) -> Result<u64, WeftonError> {
    let changed = || {
        cleanup_error(
            ErrorCode::IoError,
            "state inventory changed",
            "cleanup_inventory_changed",
        )
    };
    let mut pending = vec![path.to_path_buf()];
    let mut bytes = 0_u64;
    while let Some(dir) = pending.pop() {
        for entry in boundary.list(&dir)? {
            let child = child_path(&dir, &entry).ok_or_else(changed)?;
            if boundary.read_link(&child)?.is_some() {
                continue;
            }
            let identity = boundary.stat(&child)?.ok_or_else(changed)?;
            match identity.kind {
                EntryKind::Directory => pending.push(child),
                EntryKind::File => {
                    let (_, len) = state.filesystem().entry_stat_with_len(&root.join(&child))?;
                    if boundary.stat(&child)? != Some(identity) {
                        return Err(changed());
                    }
                    bytes = bytes.checked_add(len).ok_or_else(size_overflow)?;
                }
            }
        }
    }
    Ok(bytes)
}

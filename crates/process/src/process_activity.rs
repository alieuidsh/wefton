pub fn sample_process_members(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Option<Vec<(u32, String)>> {
    #[cfg(target_os = "linux")]
    {
        if !crate::tree_supervision::owns_tree(tree) {
            return None;
        }
        // Turn reporting uses the original process group to decide whether
        // it can ask the worker to finish a report. Keep that input stable.
        // Liveness, limits and cleanup use the entire scope independently.
        if let Some(scope) = crate::tree_supervision::scope_path(tree) {
            let candidates = crate::kill_tree::cgroup_process_ids(&scope).ok()?;
            return crate::process_group::scoped_group_names(tree, candidates);
        }
        let mut members = Vec::new();
        for pid in crate::process_group::live_descendants(tree)
            .ok()?
            .into_iter()
            .filter(|pid| *pid != tree.root_pid)
        {
            let name = match std::fs::read_to_string(format!("/proc/{pid}/comm")) {
                Ok(name) => name,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            members.push((pid, name.trim_end().to_string()));
        }
        Some(members)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tree;
        None
    }
}

pub fn sample_process_tree_activity(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Result<
    wefton_contracts::activity_event::ProcessActivitySample,
    wefton_foundation::core_error::WeftonError,
> {
    #[cfg(target_os = "linux")]
    {
        let unavailable = || wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "process activity unavailable".into(),
            details: Default::default(),
        };
        if !crate::tree_supervision::owns_tree(tree) {
            return Err(unavailable());
        }
        let root = tree.root_pid;
        let mut names = Vec::new();
        if let Some(path) = crate::tree_supervision::scope_path(tree) {
            let members = crate::kill_tree::cgroup_process_ids(&path).map_err(|_| unavailable())?;
            for pid in members.into_iter().filter(|&pid| pid != root) {
                names.push(crate::kill_tree::activity_name(pid, None).map_err(|_| unavailable())?);
            }
        } else {
            let start = tree
                .root_start_identity
                .parse()
                .map_err(|_| unavailable())?;
            let members =
                crate::kill_tree::observe_descendants(root, start).map_err(|_| unavailable())?;
            names = members.child_names(root).map_err(|_| unavailable())?;
            if names.is_empty() && members.needs_full_look() {
                return Err(unavailable());
            }
        }
        names.sort();
        names.dedup();
        Ok(wefton_contracts::activity_event::ProcessActivitySample {
            has_children: !names.is_empty(),
            names,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tree;
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "process activity unavailable".into(),
            details: Default::default(),
        })
    }
}

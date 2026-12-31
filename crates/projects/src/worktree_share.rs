#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeAgent {
    pub id: String,
    pub name: Option<String>,
    pub retired: bool,
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedPeer {
    pub agent_id: String,
    pub name: String,
}

pub trait HostPathProbe {
    fn real_path(
        &self,
        _path: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError>;
    fn is_directory(&self, _path: &str) -> bool;
    fn filesystem(&self) -> Option<&dyn wefton_state_ports::filesystem::FilesystemPort> {
        None
    }
}

pub fn shared_worktree(
    agents: &[crate::worktree_share::WorktreeAgent],
    agent: &crate::worktree_share::WorktreeAgent,
    platform: &str,
    paths: &dyn crate::worktree_share::HostPathProbe,
) -> Result<Vec<crate::worktree_share::SharedPeer>, wefton_foundation::core_error::WeftonError> {
    let Some(path) = agent.worktree.as_deref().filter(|path| !path.is_empty()) else {
        return Ok(Vec::new());
    };
    let key = resolved_key(path, platform, paths)?;
    let mut peers = Vec::new();
    for other in agents {
        if other.id == agent.id || other.retired {
            continue;
        }
        if let Some(path) = other.worktree.as_deref().filter(|path| !path.is_empty())
            && resolved_key(path, platform, paths)? == key
        {
            peers.push(SharedPeer {
                agent_id: other.id.clone(),
                name: other.name.clone().unwrap_or_else(|| other.id.clone()),
            });
        }
    }
    Ok(peers)
}

pub fn index_shared_worktrees(
    agents: &[crate::worktree_share::WorktreeAgent],
    platform: &str,
    paths: &dyn crate::worktree_share::HostPathProbe,
) -> Result<
    std::collections::BTreeMap<String, Vec<crate::worktree_share::SharedPeer>>,
    wefton_foundation::core_error::WeftonError,
> {
    let mut index = std::collections::BTreeMap::new();
    for agent in agents {
        index.insert(
            agent.id.clone(),
            shared_worktree(agents, agent, platform, paths)?,
        );
    }
    Ok(index)
}

pub fn shared_worktree_warning(peers: &[crate::worktree_share::SharedPeer]) -> String {
    let names = peers
        .iter()
        .map(|peer| peer.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Shares the worktree with {names}. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention."
    )
}

pub fn shared_worktree_reason() -> String {
    "shared_worktree".to_string()
}

fn resolved_key(
    path: &str,
    platform: &str,
    paths: &dyn HostPathProbe,
) -> Result<wefton_foundation::core_path_key::PathKey, wefton_foundation::core_error::WeftonError> {
    let resolved = paths.real_path(path)?.unwrap_or_else(|| path.to_string());
    let absolute = resolved.starts_with('/');
    let mut parts = Vec::new();
    for part in resolved.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if !absolute => parts.push(part),
            ".." => {}
            _ => parts.push(part),
        }
    }
    let mut normalized = parts.join("/");
    if absolute {
        normalized.insert(0, '/');
    }
    Ok(wefton_foundation::core_path_key::path_key(
        &normalized,
        platform,
    ))
}

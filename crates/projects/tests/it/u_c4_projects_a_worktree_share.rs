use std::collections::BTreeMap;
use wefton_foundation::core_error::WeftonError;
use wefton_projects::worktree_share::{
    HostPathProbe, SharedPeer, WorktreeAgent, index_shared_worktrees, shared_worktree,
    shared_worktree_reason, shared_worktree_warning,
};

struct Probe {
    alias: bool,
}
impl HostPathProbe for Probe {
    fn real_path(&self, path: &str) -> Result<Option<String>, WeftonError> {
        Ok(if self.alias && path == "/alias" {
            Some("/repo".into())
        } else {
            None
        })
    }
    fn is_directory(&self, _: &str) -> bool {
        false
    }
}
fn agent(id: &str, name: Option<&str>, worktree: Option<&str>, retired: bool) -> WorktreeAgent {
    WorktreeAgent {
        id: id.into(),
        name: name.map(str::to_string),
        retired,
        worktree: worktree.map(str::to_string),
    }
}
fn peer(id: &str, name: &str) -> SharedPeer {
    SharedPeer {
        agent_id: id.into(),
        name: name.into(),
    }
}
fn pair(a_path: Option<&str>, b_path: Option<&str>) -> Vec<WorktreeAgent> {
    vec![
        agent("agent_a", Some("alice"), a_path, false),
        agent("agent_b", Some("bob"), b_path, false),
    ]
}
fn peers(
    agents: &[WorktreeAgent],
    platform: &str,
    alias: bool,
) -> Result<Vec<SharedPeer>, WeftonError> {
    shared_worktree(agents, &agents[0], platform, &Probe { alias })
}
#[test]
fn p_share_reason_value() {
    assert_eq!(shared_worktree_reason(), "shared_worktree");
}
#[test]
fn p_warning_names_peers_exact() {
    assert_eq!(
        shared_worktree_warning(&[peer("b", "bob"), peer("c", "carol")]),
        "Shares the worktree with bob, carol. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention."
    );
}
#[test]
fn p_share_lists_live_peer() {
    assert_eq!(
        peers(&pair(Some("/repo"), Some("/repo")), "linux", false),
        Ok(vec![peer("agent_b", "bob")])
    );
}
#[test]
fn p_share_agent_without_worktree_has_no_peers() {
    assert_eq!(peers(&pair(None, None), "linux", false), Ok(vec![]));
}
#[test]
fn p_share_excludes_retired_peer() {
    let mut a = pair(Some("/repo"), Some("/repo"));
    a[1].retired = true;
    assert_eq!(peers(&a, "linux", false), Ok(vec![]));
}
#[test]
fn p_share_excludes_the_agent_itself() {
    let a = pair(Some("/repo"), Some("/repo"));
    assert_eq!(peers(&a[..1], "linux", false), Ok(vec![]));
}
#[test]
fn p_share_peer_name_falls_back_to_id() {
    let mut a = pair(Some("/repo"), Some("/repo"));
    a[1].name = None;
    assert_eq!(
        peers(&a, "linux", false),
        Ok(vec![peer("agent_b", "agent_b")])
    );
}
#[test]
fn p_share_trailing_separator_is_same() {
    assert_eq!(
        peers(&pair(Some("/repo"), Some("/repo/")), "linux", false),
        Ok(vec![peer("agent_b", "bob")])
    );
}
#[test]
fn p_share_dot_segment_is_same() {
    assert_eq!(
        peers(
            &pair(Some("/parent/folder"), Some("/parent/./folder")),
            "linux",
            false
        ),
        Ok(vec![peer("agent_b", "bob")])
    );
}
#[test]
fn p_share_symlink_alias_is_same() {
    assert_eq!(
        peers(&pair(Some("/repo"), Some("/alias")), "linux", true),
        Ok(vec![peer("agent_b", "bob")])
    );
}
#[test]
fn p_share_cjk_space_path_is_same() {
    let a = pair(Some("專案 工作區/甲 乙"), Some("專案 工作區/甲 乙"));
    assert_eq!(peers(&a, "linux", false), Ok(vec![peer("agent_b", "bob")]));
    assert_eq!(
        shared_worktree(&a, &a[1], "linux", &Probe { alias: false }),
        Ok(vec![peer("agent_a", "alice")])
    );
}
#[test]
fn p_share_case_folds_on_win32() {
    assert_eq!(
        peers(
            &pair(Some("/Repo/WT-1"), Some("/repo/wt-1")),
            "win32",
            false
        ),
        Ok(vec![peer("agent_b", "bob")])
    );
}
#[test]
fn p_share_case_folds_on_darwin() {
    assert_eq!(
        peers(
            &pair(Some("/Repo/WT-1"), Some("/repo/wt-1")),
            "darwin",
            false
        ),
        Ok(vec![peer("agent_b", "bob")])
    );
}
#[test]
fn p_share_case_exact_on_linux() {
    assert_eq!(
        peers(
            &pair(Some("/Repo/WT-1"), Some("/repo/wt-1")),
            "linux",
            false
        ),
        Ok(vec![])
    );
}
#[test]
fn p_index_has_every_agent() {
    let a = vec![
        agent("a", Some("alice"), Some("/repo"), false),
        agent("b", Some("bob"), Some("/repo"), false),
        agent("d", Some("dan"), Some("/repo"), false),
        agent("c", Some("carol"), Some("/other"), false),
        agent("e", Some("eve"), None, false),
    ];
    let expected = BTreeMap::from([
        ("a".into(), vec![peer("b", "bob"), peer("d", "dan")]),
        ("b".into(), vec![peer("a", "alice"), peer("d", "dan")]),
        ("d".into(), vec![peer("a", "alice"), peer("b", "bob")]),
        ("c".into(), vec![]),
        ("e".into(), vec![]),
    ]);
    assert_eq!(
        index_shared_worktrees(&a, "linux", &Probe { alias: false }),
        Ok(expected)
    );
}
#[test]
fn p_index_retired_agent_keeps_live_peers() {
    let a = vec![
        agent("r", Some("retired"), Some("/repo"), true),
        agent("l", Some("live"), Some("/repo"), false),
    ];
    let expected = BTreeMap::from([("r".into(), vec![peer("l", "live")]), ("l".into(), vec![])]);
    assert_eq!(
        index_shared_worktrees(&a, "linux", &Probe { alias: false }),
        Ok(expected)
    );
}

#[test]
fn edge_warning_empty_peers() {
    assert_eq!(
        shared_worktree_warning(&[]),
        "Shares the worktree with . Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention."
    );
}

#[test]
fn edge_warning_duplicate_peers() {
    assert_eq!(
        shared_worktree_warning(&[peer("b", "bob"), peer("b", "bob")]),
        "Shares the worktree with bob, bob. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention."
    );
}

#[test]
fn edge_warning_non_ascii_name() {
    assert_eq!(
        shared_worktree_warning(&[peer("b", "小明")]),
        "Shares the worktree with 小明. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention."
    );
}

#[test]
fn edge_share_empty_agents() {
    let a = agent("a", Some("alice"), Some("/repo"), false);
    assert_eq!(
        shared_worktree(&[], &a, "linux", &Probe { alias: false }),
        Ok(vec![])
    );
}

#[test]
fn edge_share_duplicate_peers() {
    let a = pair(Some("/repo"), Some("/repo"));
    let agents = vec![a[0].clone(), a[1].clone(), a[1].clone()];
    assert_eq!(
        peers(&agents, "linux", false),
        Ok(vec![peer("agent_b", "bob"), peer("agent_b", "bob")])
    );
}

#[test]
fn edge_index_empty_agents() {
    assert_eq!(
        index_shared_worktrees(&[], "linux", &Probe { alias: false }),
        Ok(BTreeMap::new())
    );
}

#[test]
fn edge_index_non_ascii_name() {
    let agents = vec![
        agent("a", Some("小明"), Some("/repo"), false),
        agent("b", Some("bob"), Some("/repo"), false),
    ];
    let expected = BTreeMap::from([
        ("a".into(), vec![peer("b", "bob")]),
        ("b".into(), vec![peer("a", "小明")]),
    ]);
    assert_eq!(
        index_shared_worktrees(&agents, "linux", &Probe { alias: false }),
        Ok(expected)
    );
}

#[test]
fn edge_index_duplicate_ids() {
    let agents = vec![
        agent("a", Some("alice"), Some("/repo"), false),
        agent("b", Some("bob"), Some("/repo"), false),
        agent("b", Some("bob"), Some("/repo"), false),
    ];
    let expected = BTreeMap::from([
        ("a".into(), vec![peer("b", "bob"), peer("b", "bob")]),
        ("b".into(), vec![peer("a", "alice")]),
    ]);
    assert_eq!(
        index_shared_worktrees(&agents, "linux", &Probe { alias: false }),
        Ok(expected)
    );
}

struct WindowsProbe;
impl HostPathProbe for WindowsProbe {
    fn real_path(&self, path: &str) -> Result<Option<String>, WeftonError> {
        Ok(match path {
            "C:\\Repo\\work" | "C:\\alias" => Some("C:\\Repo\\work".into()),
            _ => None,
        })
    }
    fn is_directory(&self, _: &str) -> bool {
        false
    }
}

#[test]
fn edge_share_windows_probe_paths() {
    let agents = pair(Some("C:\\Repo\\work"), Some("C:\\alias"));
    assert_eq!(
        shared_worktree(&agents, &agents[0], "win32", &WindowsProbe),
        Ok(vec![peer("agent_b", "bob")])
    );
}

#[test]
fn edge_share_probe_resolves_no_paths() {
    let agents = pair(Some("/repo"), Some("/repo/"));
    assert_eq!(
        peers(&agents, "linux", false),
        Ok(vec![peer("agent_b", "bob")])
    );
}

#[test]
fn edge_index_probe_resolves_no_paths() {
    let agents = pair(Some("/repo"), Some("/repo/"));
    let expected = BTreeMap::from([
        ("agent_a".into(), vec![peer("agent_b", "bob")]),
        ("agent_b".into(), vec![peer("agent_a", "alice")]),
    ]);
    assert_eq!(
        index_shared_worktrees(&agents, "linux", &Probe { alias: false }),
        Ok(expected)
    );
}

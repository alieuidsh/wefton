#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub files: Vec<String>,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyKind {
    SingleOwnerChain,
    ParallelIndependent,
    QueuedConflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyDecision {
    pub kind: DependencyKind,
    pub reasons: Vec<String>,
    pub conflicts: Vec<String>,
    pub slices: Vec<String>,
    /// Every part in dependency order (prerequisites first).
    pub order: Vec<String>,
    /// Parts that can run now (never queued by another part's overlap).
    pub runnable_parts: Vec<String>,
    /// Only the parts whose write scope overlaps in-flight work.
    pub queued_parts: Vec<String>,
}

/// Lexical identity for a project-relative write scope. Treat both
/// separators alike, but preserve case on case-sensitive targets.
pub fn scope(path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') || path.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let name = parts.join("/");
    #[cfg(windows)]
    let name = name.to_lowercase();
    Some(name)
}

pub fn paths_overlap(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (scope(a), scope(b)) else {
        // A legacy, ambiguous scope must not grant concurrent ownership.
        return true;
    };
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn shared_files(a: &[String], b: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for x in a {
        if b.iter().any(|y| paths_overlap(x, y)) && !out.contains(x) {
            out.push(x.clone());
        }
    }
    out
}

/// Resolve all edges before scheduling. Each pass preserves the input
/// order of prerequisites that become ready together.
pub fn checked_order(parts: &[Part]) -> Result<Vec<String>, String> {
    let mut ids = std::collections::BTreeSet::new();
    for part in parts {
        if !ids.insert(part.id.trim()) {
            return Err(format!(
                "duplicate part {} / 重複的部分 {}",
                part.id, part.id
            ));
        }
    }
    for part in parts {
        for dep in &part.depends_on {
            if !ids.contains(dep.as_str()) {
                return Err(format!(
                    "part {} needs unknown part {dep} / 部分 {} 需要不存在的部分 {dep}",
                    part.id, part.id
                ));
            }
        }
    }
    let mut order = Vec::new();
    let mut remaining = parts.iter().collect::<Vec<_>>();
    while !remaining.is_empty() {
        let previous = remaining.len();
        remaining.retain(|part| {
            if part.depends_on.iter().all(|id| order.contains(id)) {
                order.push(part.id.clone());
                false
            } else {
                true
            }
        });
        if previous == remaining.len() {
            let cycle = remaining
                .iter()
                .map(|part| part.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "dependency cycle blocks {cycle} / 循環相依阻擋 {cycle}"
            ));
        }
    }
    Ok(order)
}

fn has_dependency_edges(parts: &[Part]) -> bool {
    parts.iter().any(|p| !p.depends_on.is_empty())
}

pub fn assess(parts: &[Part], inflight_files: &[String]) -> DependencyDecision {
    // 1. Conflict partitioning first: which parts overlap in-flight work.
    let mut conflicts: Vec<String> = Vec::new();
    let mut blocked: Vec<String> = Vec::new();
    let mut directly_conflicted: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for part in parts {
        let shared = shared_files(&part.files, inflight_files);
        if !shared.is_empty() {
            blocked.push(part.id.clone());
            directly_conflicted.insert(part.id.clone());
            for file in shared {
                conflicts.push(format!(
                    "part {} write scope overlaps work already in flight at {file} (conflict, not a dependency) / 部分 {} 的寫入範圍與進行中工作在 {file} 重疊（是衝突，不是相依）",
                    part.id, part.id
                ));
            }
        }
    }
    // 2. Dependency edges are examined before anything is called
    // runnable: a part whose prerequisite is blocked (directly or
    // through a chain) cannot start, even when its own files are free.
    let mut changed = true;
    while changed {
        changed = false;
        for part in parts {
            if blocked.contains(&part.id) {
                continue;
            }
            if part.depends_on.iter().any(|dep| blocked.contains(dep)) {
                blocked.push(part.id.clone());
                changed = true;
            }
        }
    }
    let order = match checked_order(parts) {
        Ok(order) => order,
        Err(reason) => {
            return DependencyDecision {
                kind: DependencyKind::QueuedConflict,
                reasons: vec![reason],
                conflicts,
                slices: Vec::new(),
                order: Vec::new(),
                runnable_parts: Vec::new(),
                queued_parts: parts.iter().map(|part| part.id.clone()).collect(),
            };
        }
    };
    let runnable_parts: Vec<String> = order
        .iter()
        .filter(|id| !blocked.contains(id))
        .cloned()
        .collect();
    let queued_parts: Vec<String> = order
        .iter()
        .filter(|id| blocked.contains(id))
        .cloned()
        .collect();
    if !conflicts.is_empty() {
        let mut reasons = vec![
            "write-scope overlap with in-flight work is a conflict signal; queue only the overlapping part and its dependents / 與進行中工作的寫入範圍重疊是衝突訊號；只排隊重疊的部分與其相依部分".to_string(),
        ];
        for part in parts {
            if blocked.contains(&part.id) && !directly_conflicted.contains(&part.id) {
                reasons.push(format!(
                    "part {} waits because its prerequisite is queued / 部分 {} 因其前置部分被排隊而等待",
                    part.id, part.id
                ));
            }
        }
        if runnable_parts.is_empty() {
            reasons.push("every part overlaps in-flight work or waits on a queued part; nothing can start yet / 每個部分都與進行中工作重疊或在等待被排隊的部分；目前無法開始".into());
        }
        return DependencyDecision {
            kind: DependencyKind::QueuedConflict,
            reasons,
            conflicts,
            slices: runnable_parts.clone(),
            order,
            runnable_parts,
            queued_parts,
        };
    }
    if parts.len() <= 1 {
        return DependencyDecision {
            kind: DependencyKind::SingleOwnerChain,
            reasons: vec!["one goal with one write scope goes to one worker end to end / 單一目標與單一寫入範圍由一位工人端到端完成".into()],
            conflicts: Vec::new(),
            slices: order.clone(),
            runnable_parts: order.clone(),
            order,
            queued_parts: Vec::new(),
        };
    }
    let mut dependent = has_dependency_edges(parts);
    let mut reasons: Vec<String> = Vec::new();
    for part in parts {
        if !part.depends_on.is_empty() {
            reasons.push(format!(
                "part {} depends on {} / 部分 {} 相依於 {}",
                part.id,
                part.depends_on.join(", "),
                part.id,
                part.depends_on.join(", ")
            ));
        }
    }
    for i in 0..parts.len() {
        for j in (i + 1)..parts.len() {
            let shared = shared_files(&parts[i].files, &parts[j].files);
            if !shared.is_empty() {
                dependent = true;
                reasons.push(format!(
                    "parts {} and {} share write scope {} / 部分 {} 與 {} 共用寫入範圍 {}",
                    parts[i].id,
                    parts[j].id,
                    shared.join(", "),
                    parts[i].id,
                    parts[j].id,
                    shared.join(", ")
                ));
            }
        }
    }
    if dependent {
        reasons.push(
            "dependent chain goes to one worker end to end; slices are listed in dependency order, each standing on its own / 相依鏈由一位工人端到端完成；切片依相依順序列出，各自獨立成立".into(),
        );
        DependencyDecision {
            kind: DependencyKind::SingleOwnerChain,
            reasons,
            conflicts: Vec::new(),
            slices: order.clone(),
            runnable_parts: order.clone(),
            order,
            queued_parts: Vec::new(),
        }
    } else {
        DependencyDecision {
            kind: DependencyKind::ParallelIndependent,
            reasons: vec![
                "parts have disjoint write scopes and no dependency edge; run parallel workers at once / 各部分寫入範圍互斥且沒有相依邊；可同時派多位工人".into(),
            ],
            conflicts: Vec::new(),
            slices: order.clone(),
            runnable_parts: order.clone(),
            order,
            queued_parts: Vec::new(),
        }
    }
}

impl DependencyKind {
    pub fn name(&self) -> &'static str {
        match self {
            DependencyKind::SingleOwnerChain => "single_owner_chain",
            DependencyKind::ParallelIndependent => "parallel_independent",
            DependencyKind::QueuedConflict => "queued_conflict",
        }
    }
}

/// Connected components of a prerequisite-ordered, runnable partition.
/// A later writer can join several earlier groups, so always preserve
/// the original order after merging components.
pub fn worker_groups(ordered: &[Part]) -> Vec<Vec<usize>> {
    let mut labels: Vec<_> = (0..ordered.len()).collect();
    for (i, part) in ordered.iter().enumerate() {
        for (j, prior) in ordered[..i].iter().enumerate() {
            if labels[i] == labels[j] {
                continue;
            }
            let linked = part.depends_on.contains(&prior.id)
                || part
                    .files
                    .iter()
                    .any(|file| prior.files.iter().any(|other| paths_overlap(file, other)));
            if linked {
                let (keep, merge) = (labels[i].min(labels[j]), labels[i].max(labels[j]));
                for label in &mut labels[..=i] {
                    if *label == merge {
                        *label = keep;
                    }
                }
            }
        }
    }
    let mut groups = std::collections::BTreeMap::<usize, Vec<usize>>::new();
    for (i, label) in labels.into_iter().enumerate() {
        groups.entry(label).or_default().push(i);
    }
    groups.into_values().collect()
}

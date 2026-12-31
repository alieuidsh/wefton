//! ACCEPTANCE:
use std::collections::{BTreeSet, HashMap, HashSet};
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::ErrorCode;
use wefton_task_rules::task_dag::{
    DependencyEdge, DependentAction, assert_acyclic, assert_task_transition, can_transition_task,
    dependent_action, find_cycle, initial_task_state, max_dependencies, reopen_on_task_assign,
    task_transitions, validate_dependencies,
};

// Tiny seeded splitmix64 generator; every assertion message carries the
// seed (and step/iteration) so a failure replays exactly. No rand, no clock.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

const SEEDS: [u64; 8] = [
    0x5eed_0001,
    0x5eed_0011,
    0x5eed_0101,
    0x5eed_1111,
    42,
    0xdead_beef_cafe,
    0x9e37_79b9_7f4a_7c15,
    0x0123_4567_89ab_cdef,
];

const STATES: [TaskState; 9] = [
    TaskState::Pending,
    TaskState::Ready,
    TaskState::Assigned,
    TaskState::InProgress,
    TaskState::Reported,
    TaskState::Verified,
    TaskState::Done,
    TaskState::Failed,
    TaskState::Cancelled,
];

// Independent model table (indices into STATES), derived from the brief's
// named machine, not by calling production code.
fn model_targets(from: usize) -> &'static [usize] {
    match from {
        0 => &[1, 8, 7],    // Pending -> Ready, Cancelled, Failed
        1 => &[2, 8, 0],    // Ready -> Assigned, Cancelled, Pending
        2 => &[3, 1, 8, 7], // Assigned -> InProgress, Ready, Cancelled, Failed
        3 => &[4, 8, 7, 2], // InProgress -> Reported, Cancelled, Failed, Assigned
        4 => &[5, 7, 3, 8], // Reported -> Verified, Failed, InProgress, Cancelled
        5 => &[6, 8],       // Verified -> Done, Cancelled (a verified task can be dropped)
        _ => &[],           // Done, Failed, Cancelled are terminal
    }
}

fn model_can(from: usize, to: usize) -> bool {
    model_targets(from).contains(&to)
}

fn idx(state: &TaskState) -> usize {
    STATES.iter().position(|s| s == state).expect("known state")
}

fn st(i: usize) -> TaskState {
    STATES[i].clone()
}

fn edge(upstream: &str, downstream: &str) -> DependencyEdge {
    DependencyEdge {
        upstream: upstream.to_string(),
        downstream: downstream.to_string(),
    }
}

// Model DFS (recursive colouring) over the edge list as given, duplicates
// and self-edges included. Returns true iff a back edge exists.
fn model_has_cycle(edges: &[DependencyEdge]) -> bool {
    let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut nodes: Vec<&str> = Vec::new();
    for e in edges {
        for name in [&e.upstream, &e.downstream] {
            if !adjacency.contains_key(name.as_str()) {
                adjacency.insert(name.as_str(), Vec::new());
                nodes.push(name.as_str());
            }
        }
        adjacency
            .get_mut(e.upstream.as_str())
            .expect("node inserted")
            .push(e.downstream.as_str());
    }
    fn visit<'a>(
        node: &'a str,
        adjacency: &HashMap<&'a str, Vec<&'a str>>,
        colour: &mut HashMap<&'a str, u8>,
    ) -> bool {
        colour.insert(node, 1);
        for child in &adjacency[node] {
            match colour.get(child).copied().unwrap_or(0) {
                1 => return true,
                0 if visit(child, adjacency, colour) => return true,
                _ => {}
            }
        }
        colour.insert(node, 2);
        false
    }
    let mut colour: HashMap<&str, u8> = HashMap::new();
    nodes
        .iter()
        .any(|n| colour.get(n).copied().unwrap_or(0) == 0 && visit(n, &adjacency, &mut colour))
}

fn assert_real_cycle(cycle: &[String], edges: &[DependencyEdge], ctx: &str) {
    let edge_set: HashSet<(&str, &str)> = edges
        .iter()
        .map(|e| (e.upstream.as_str(), e.downstream.as_str()))
        .collect();
    assert!(cycle.len() >= 2, "{ctx}: cycle too short {cycle:?}");
    assert_eq!(
        cycle.first(),
        cycle.last(),
        "{ctx}: cycle not closed {cycle:?}"
    );
    let body: HashSet<&str> = cycle[..cycle.len() - 1]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        body.len(),
        cycle.len() - 1,
        "{ctx}: cycle repeats a node {cycle:?}"
    );
    for pair in cycle.windows(2) {
        assert!(
            edge_set.contains(&(pair[0].as_str(), pair[1].as_str())),
            "{ctx}: returned step {} -> {} is not an edge of {edges:?}",
            pair[0],
            pair[1]
        );
    }
}

fn is_task_id_model(value: &str) -> bool {
    value.strip_prefix("task_").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn model_deps_ok(deps: &[String]) -> bool {
    deps.len() <= max_dependencies() && deps.iter().all(|d| is_task_id_model(d)) && {
        let mut seen = HashSet::new();
        deps.iter().all(|d| seen.insert(d.as_str()))
    }
}

fn first_dead_model(upstream: &[usize]) -> Option<usize> {
    upstream.iter().copied().find(|s| matches!(s, 7 | 8))
}

fn all_done_model(upstream: &[usize]) -> bool {
    // Vacuous truth on empty is main's behaviour (task_dag.rs all_done):
    // empty upstream promotes to Ready/Assigned, never Pending/KeepPending.
    upstream.iter().all(|s| *s == 6)
}

fn model_dependent(upstream: &[usize], has_assignee: bool) -> DependentAction {
    match first_dead_model(upstream) {
        Some(7) => DependentAction::CancelUpstreamFailed,
        Some(_) => DependentAction::CancelUpstreamCancelled,
        None if !all_done_model(upstream) => DependentAction::KeepPending,
        None if has_assignee => DependentAction::PromoteToAssigned,
        None => DependentAction::PromoteToReady,
    }
}

fn model_initial(upstream: &[usize], has_assignee: bool) -> TaskState {
    if first_dead_model(upstream).is_some() {
        TaskState::Cancelled
    } else if !all_done_model(upstream) {
        TaskState::Pending
    } else if has_assignee {
        TaskState::Assigned
    } else {
        TaskState::Ready
    }
}

fn states_of(indices: &[usize]) -> Vec<TaskState> {
    indices.iter().map(|i| st(*i)).collect()
}

#[test]
fn random_i1_every_pair_agrees_and_terminal_reachable() {
    let prod_edges: BTreeSet<(usize, usize)> = task_transitions()
        .iter()
        .map(|t| (idx(&t.from), idx(&t.to)))
        .collect();
    let model_edges: BTreeSet<(usize, usize)> = (0..9)
        .flat_map(|f| model_targets(f).iter().map(move |t| (f, *t)))
        .collect();
    assert_eq!(prod_edges, model_edges, "seed=0 transitions()==model table");
    assert_eq!(prod_edges.len(), 20, "seed=0 edge count");
    for from in 0..9 {
        for to in 0..9 {
            let want = model_can(from, to);
            let ctx = format!("seed=0 pair {from}->{to}");
            assert_eq!(can_transition_task(st(from), st(to)), want, "{ctx} can");
            assert_eq!(
                prod_edges.contains(&(from, to)),
                want,
                "{ctx} transitions()"
            );
            match assert_task_transition(st(from), st(to)) {
                Ok(()) => assert!(want, "{ctx} assert Ok but model forbids"),
                Err(e) => {
                    assert!(!want, "{ctx} assert Err but model allows");
                    assert_eq!(e.code, ErrorCode::InvalidTransition, "{ctx} code");
                }
            }
        }
    }
    for terminal in [6usize, 7, 8] {
        assert!(
            model_targets(terminal).is_empty(),
            "seed=0 terminal {terminal} model"
        );
        assert!(
            !prod_edges.iter().any(|(f, _)| *f == terminal),
            "seed=0 terminal {terminal} has outgoing production edge"
        );
    }
    assert_eq!(
        model_targets(5),
        &[6, 8],
        "seed=0 Verified to Done, or dropped to Cancelled"
    );
    // BFS over production edges: some terminal, and Done itself, reachable
    // from every non-terminal state.
    for start in 0..6usize {
        let mut seen = BTreeSet::from([start]);
        let mut frontier = vec![start];
        while let Some(cur) = frontier.pop() {
            for t in model_targets(cur) {
                if seen.insert(*t) {
                    frontier.push(*t);
                }
            }
        }
        assert!(
            seen.contains(&6) || seen.contains(&7) || seen.contains(&8),
            "seed=0 no terminal reachable from {start}"
        );
        assert!(seen.contains(&6), "seed=0 Done not reachable from {start}");
        let _ = &prod_edges;
    }
}

#[test]
fn random_i2_walks_never_leave_table() {
    for seed in SEEDS {
        let mut rng = Rng(seed);
        let mut current = rng.below(9);
        let mut moves = 0usize;
        for step in 0..5_000usize {
            let to = rng.below(9);
            let want = model_can(current, to);
            assert_eq!(
                can_transition_task(st(current), st(to)),
                want,
                "seed={seed:#x} step={step} {current}->{to} can"
            );
            let transition = assert_task_transition(st(current), st(to));
            assert_eq!(
                transition.is_ok(),
                want,
                "seed={seed:#x} step={step} {current}->{to} assert"
            );
            if transition.is_ok() {
                assert!(
                    want,
                    "seed={seed:#x} step={step} {current}->{to} walked outside table"
                );
                current = to;
                moves += 1;
            }
            if model_targets(current).is_empty() {
                current = rng.below(6); // restart walk at a non-terminal state
            }
        }
        assert!(moves > 100, "seed={seed:#x} walk barely moved: {moves}");
    }
}

#[test]
fn random_i3_graphs_find_cycle_iff_model_dfs() {
    let mut cyclic = 0usize;
    let mut acyclic = 0usize;
    let mut self_edges = 0usize;
    let mut duplicate_edges = 0usize;
    for seed in SEEDS {
        let mut rng = Rng(seed);
        for iter in 0..300usize {
            let pool_size = 1 + rng.below(40); // up to 40 named nodes
            let names: Vec<String> = (0..pool_size).map(|i| format!("n{i}")).collect();
            let extra_unknown = rng.below(4); // edges may name unknown ids
            let dag_biased = rng.below(2) == 0 || iter % 17 == 0;
            let edge_count = rng.below(81);
            let mut edges: Vec<DependencyEdge> = Vec::new();
            for _ in 0..edge_count {
                let pick = |rng: &mut Rng| {
                    if rng.below(10) == 0 && extra_unknown > 0 {
                        format!("u{}", rng.below(extra_unknown))
                    } else {
                        names[rng.below(pool_size)].clone()
                    }
                };
                let a = rng.below(pool_size);
                let b = if dag_biased {
                    // forward in index order only, so acyclic unless forced below
                    let lo = a;
                    lo + rng.below(pool_size - lo)
                } else {
                    rng.below(pool_size)
                };
                let (up, down) = if rng.below(10) == 0 && extra_unknown > 0 {
                    (pick(&mut rng), names[b].clone())
                } else {
                    (names[a].clone(), names[b].clone())
                };
                if up == down {
                    self_edges += 1;
                }
                edges.push(edge(&up, &down));
            }
            if iter % 19 == 0 && edges.len() >= 2 {
                let dup = edges[0].clone();
                duplicate_edges += 1;
                edges.push(dup);
            }
            if iter % 17 == 0 {
                // Sole cycle in an otherwise DAG-biased graph: a self-edge.
                // (Makes the ignore-self-edges mutation fail deterministically.)
                edges.push(edge("n0", "n0"));
                self_edges += 1;
            }
            let ctx = format!("seed={seed:#x} iter={iter} edges={edges:?}");
            let model = model_has_cycle(&edges);
            match find_cycle(&edges) {
                Ok(Some(cycle)) => {
                    assert!(
                        model,
                        "{ctx} production found cycle, model has none: {cycle:?}"
                    );
                    assert_real_cycle(&cycle, &edges, &ctx);
                }
                Ok(None) => assert!(!model, "{ctx} production found no cycle, model DFS does"),
                Err(e) => panic!("{ctx} find_cycle Err {e:?}"),
            }
            match assert_acyclic(&edges) {
                Ok(()) => assert!(!model, "{ctx} assert_acyclic Ok but model cyclic"),
                Err(e) => {
                    assert!(model, "{ctx} assert_acyclic Err but model acyclic");
                    assert_eq!(e.code, ErrorCode::CycleDetected, "{ctx} code");
                }
            }
            if model { cyclic += 1 } else { acyclic += 1 }
        }
    }
    assert!(
        cyclic > 0 && acyclic > 0,
        "seed=graph counts cyclic={cyclic} acyclic={acyclic}"
    );
    assert!(self_edges > 0, "seed=graph self-edges never generated");
    assert!(
        duplicate_edges > 0,
        "seed=graph duplicate edges never generated"
    );
}

fn valid_id(n: u64) -> String {
    format!("task_{n:032x}")
}

#[test]
fn random_i4_dependency_lists_match_model() {
    let invalid_pool: Vec<String> = vec![
        String::new(),
        " ".to_string(),
        "task_".to_string(),
        format!("task_{}", "0".repeat(31)),
        format!("task_{}0", "0".repeat(32)),
        format!("Task_{}", "0".repeat(32)),
        format!("task-{}", "f".repeat(32)),
        format!("agent_{}", "a".repeat(32)),
        format!("task_{}A", &"0".repeat(31)),
        format!("task_{}\u{e9}", &"0".repeat(31)),
        "task_xyz".to_string(),
    ];
    let mut accepted = 0usize;
    let mut refused_long = 0usize;
    let mut refused_invalid = 0usize;
    let mut refused_dup = 0usize;
    for seed in SEEDS {
        let mut rng = Rng(seed ^ 0xa11ce);
        for iter in 0..300usize {
            let mode = iter % 4;
            let base = rng.next_u64() % 1_000_000;
            let mut deps: Vec<String> = match mode {
                1 => (0..=max_dependencies() + rng.below(5))
                    .map(|i| valid_id(base + i as u64))
                    .collect(),
                _ => {
                    let len = rng.below(max_dependencies() + 1);
                    (0..len).map(|i| valid_id(base + i as u64)).collect()
                }
            };
            if mode == 2 {
                let bad = invalid_pool[rng.below(invalid_pool.len())].clone();
                if deps.is_empty() {
                    deps.push(bad);
                } else {
                    let pos = rng.below(deps.len());
                    deps[pos] = bad;
                }
            } else if mode == 3 {
                while deps.len() < 2 {
                    let n = deps.len() as u64;
                    deps.push(valid_id(base + n));
                }
                let first = deps[0].clone();
                let pos = 1 + rng.below(deps.len() - 1);
                deps[pos] = first;
            } else if mode == 0 && rng.below(6) == 0 {
                // Unbiased sprinkle: sometimes corrupt one entry.
                if !deps.is_empty() && rng.below(3) == 0 {
                    let pos = rng.below(deps.len());
                    deps[pos] = invalid_pool[rng.below(invalid_pool.len())].clone();
                }
            }
            let ctx = format!("seed={seed:#x} iter={iter} mode={mode} deps={deps:?}");
            let want_ok = model_deps_ok(&deps);
            match validate_dependencies(&deps) {
                Ok(()) => assert!(want_ok, "{ctx} production Ok, model refuses"),
                Err(e) => {
                    assert!(!want_ok, "{ctx} production Err, model accepts");
                    assert_eq!(e.code, ErrorCode::InvalidInput, "{ctx} code");
                }
            }
            if want_ok {
                accepted += 1;
            } else if deps.len() > max_dependencies() {
                refused_long += 1;
            } else if deps.iter().any(|d| !is_task_id_model(d)) {
                refused_invalid += 1;
            } else {
                refused_dup += 1;
            }
        }
    }
    assert_eq!(max_dependencies(), 50, "seed=0 max_dependencies");
    assert!(accepted > 0, "seed=deps accepted=0");
    assert!(refused_long > 0, "seed=deps refused_long=0");
    assert!(refused_invalid > 0, "seed=deps refused_invalid=0");
    assert!(refused_dup > 0, "seed=deps refused_dup=0");
}

#[test]
fn random_i5_i6_upstream_multisets_and_reopen() {
    let mut empty = 0usize;
    let mut failed_first = 0usize;
    let mut cancelled_first = 0usize;
    let mut both_dead = 0usize;
    let mut all_done_nonempty = 0usize;
    let mut unfinished = 0usize;
    for seed in SEEDS {
        let mut rng = Rng(seed ^ 0xb0b);
        for iter in 0..400usize {
            let has_assignee = rng.below(2) == 0;
            let upstream: Vec<usize> = if iter % 11 == 0 {
                Vec::new() // empty pins vacuous all_done == true
            } else if iter % 13 == 0 {
                vec![7, 8] // both dead: first (Failed) must win
            } else if iter % 17 == 0 {
                vec![8, 7] // both dead: first (Cancelled) must win
            } else {
                (0..rng.below(9)).map(|_| rng.below(9)).collect()
            };
            let states = states_of(&upstream);
            let ctx =
                format!("seed={seed:#x} iter={iter} upstream={upstream:?} assignee={has_assignee}");
            let want_action = model_dependent(&upstream, has_assignee);
            assert_eq!(
                dependent_action(&states, has_assignee),
                want_action,
                "{ctx} dependent_action"
            );
            let want_initial = model_initial(&upstream, has_assignee);
            assert_eq!(
                initial_task_state(&states, has_assignee),
                want_initial,
                "{ctx} initial"
            );
            // I6 agreement: initial state is the state dependent_action implies.
            let implied = match want_action {
                DependentAction::CancelUpstreamFailed
                | DependentAction::CancelUpstreamCancelled => TaskState::Cancelled,
                DependentAction::KeepPending => TaskState::Pending,
                DependentAction::PromoteToReady => TaskState::Ready,
                DependentAction::PromoteToAssigned => TaskState::Assigned,
            };
            assert_eq!(want_initial, implied, "{ctx} initial vs dependent");
            // Reopen of the initial state agrees with the model.
            match reopen_on_task_assign(want_initial.clone()) {
                Ok(r) => {
                    assert!(
                        !matches!(
                            want_initial,
                            TaskState::Done | TaskState::Failed | TaskState::Cancelled
                        ),
                        "{ctx} reopen Ok for terminal initial"
                    );
                    assert_eq!(r.state, want_initial, "{ctx} reopen state");
                    assert!(!r.blocked, "{ctx} reopen blocked");
                }
                Err(e) => {
                    assert!(
                        matches!(
                            want_initial,
                            TaskState::Done | TaskState::Failed | TaskState::Cancelled
                        ),
                        "{ctx} reopen Err for non-terminal initial {want_initial:?}"
                    );
                    assert_eq!(e.code, ErrorCode::Conflict, "{ctx} reopen code");
                }
            }
            // Reopen of a random single state (covers Reported -> Assigned).
            let single = rng.below(9);
            let ctx1 = format!("seed={seed:#x} iter={iter} single={single}");
            match reopen_on_task_assign(st(single)) {
                Ok(r) => {
                    let want = if single == 4 {
                        TaskState::Assigned
                    } else {
                        st(single)
                    };
                    assert!(!matches!(single, 6..=8), "{ctx1} reopen Ok for terminal");
                    assert_eq!(r.state, want, "{ctx1} reopen single state");
                    assert!(!r.blocked, "{ctx1} reopen single blocked");
                }
                Err(e) => {
                    assert!(matches!(single, 6..=8), "{ctx1} reopen Err for {single}");
                    assert_eq!(e.code, ErrorCode::Conflict, "{ctx1} reopen single code");
                }
            }
            if upstream.is_empty() {
                empty += 1;
            }
            match first_dead_model(&upstream) {
                Some(7) => failed_first += 1,
                Some(_) => cancelled_first += 1,
                None if !upstream.is_empty() && all_done_model(&upstream) => all_done_nonempty += 1,
                None => unfinished += 1,
            }
            if upstream.contains(&7) && upstream.contains(&8) {
                both_dead += 1;
            }
        }
    }
    assert!(empty > 0, "seed=upstream empty=0");
    assert!(
        failed_first > 0 && cancelled_first > 0,
        "seed=upstream first-dead counts {failed_first}/{cancelled_first}"
    );
    assert!(both_dead > 0, "seed=upstream both-dead=0");
    assert!(all_done_nonempty > 0, "seed=upstream all_done=0");
    assert!(unfinished > 0, "seed=upstream unfinished=0");
}

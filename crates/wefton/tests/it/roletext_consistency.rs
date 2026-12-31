//! The role texts say what the program does. Every claim in the
//! texts about a right, a limit, a mode, or a command is compared here with
//! the code that decides it, so the two cannot drift apart again.

use std::path::PathBuf;
use wefton_policy_rules::rbac::{AgentRole, permissions};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[path = "../../../session-rules/tests/it/cjk.rs"]
mod cjk;
use cjk::is_cjk;

fn agent_texts() -> Vec<(String, String)> {
    let mut files = Vec::new();
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        files.push(format!("crates/mods/builtin/roles/{role}.md"));
        files.push(format!("crates/mods/core/roles/{role}.md"));
        files.push(format!("crates/mods/builtin/details/{role}.md"));
        files.push(format!("crates/mods/core/details/{role}.md"));
    }
    files.push("crates/mods/builtin/details/shared.md".to_string());
    files.push("crates/mods/core/details/shared.md".to_string());
    files.push("crates/session-rules/prompts/roles/integrator.md".to_string());
    files.push("crates/session-rules/prompts/l2/integrator.md".to_string());
    for skill in [
        "wefton",
        "wefton-dispatch",
        "wefton-handover",
        "wefton-leader",
    ] {
        files.push(format!("assets/skills/{skill}/SKILL.md"));
    }
    files.push("assets/skills/new-skill/skill.md".to_string());
    files
        .into_iter()
        .map(|f| {
            let text = read(&f);
            (f, text)
        })
        .collect()
}

#[test]
fn no_cjk_in_agent_texts() {
    for (name, text) in agent_texts() {
        let hits: Vec<char> = text.chars().filter(|c| is_cjk(*c)).take(5).collect();
        assert!(hits.is_empty(), "{name} carries CJK: {hits:?}");
    }
}

#[test]
fn who_may_sentences_match_the_gates() {
    let handover = read("assets/skills/wefton-handover/SKILL.md");
    // The gate (review_assign/lifecycle.rs `may_allow_same_vendor`, covered
    // by `the_leader_may_name_the_same_vendor_and_others_may_not`) lets a
    // person or the project's current leader allow the same vendor.
    assert!(
        handover.contains("a person or the leader may allow the same vendor"),
        "handover names who may override diversity"
    );
    assert!(
        !handover.contains("human-only"),
        "no human-only diversity claim may come back"
    );
    // Leader-only powers against the rbac table.
    let leader = permissions(AgentRole::Leader);
    assert!(leader.contains(&"agent.spawn".to_string()));
    assert!(leader.contains(&"task.close".to_string()));
    for role in [
        AgentRole::Worker,
        AgentRole::Reviewer,
        AgentRole::Researcher,
        AgentRole::Dispatcher,
        AgentRole::Integrator,
    ] {
        let grants = permissions(role);
        assert!(!grants.contains(&"agent.spawn".to_string()));
        assert!(!grants.contains(&"task.close".to_string()));
    }
    let dispatch = read("assets/skills/wefton-dispatch/SKILL.md");
    assert!(dispatch.contains("only the leader holds `agent.spawn`"));
    assert!(handover.contains("Only the leader holds `task.close`"));
    // The shared L2 authorization rule is the L1 rule: ask the leader
    // first, only the named exceptions need the person.
    let shared = read("crates/mods/builtin/details/shared.md");
    assert!(shared.contains("Ask the leader before paid calls"));
    assert!(shared.contains("needs the person."));
    assert!(!shared.contains("A human authorizes"));
}

/// The reviewer is shown one form of a finding, the one the count reads.
#[test]
fn every_text_shows_the_one_finding_row() {
    use wefton_review_rules::converge::{ROW_SHAPE, finding_rows_request};
    let l2 = wefton_session_rules::role_prompts::l2_details("reviewer").unwrap();
    let asked = finding_rows_request("t", "");
    for text in [&l2, &asked] {
        assert!(text.contains(ROW_SHAPE), "{text}");
    }
    let mut texts = vec![asked];
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        texts.push(wefton_session_rules::role_prompts::prompt(role).unwrap());
        texts.push(wefton_session_rules::role_prompts::l2_details(role).unwrap());
    }
    texts.push(read("crates/review-rules/src/review_directives.rs"));
    texts.push(read("docs/roles.md"));
    texts.push(read("assets/skills/wefton-dispatch/SKILL.md"));
    for text in texts {
        assert_eq!(
            text.matches("Finding: <").count(),
            text.matches(ROW_SHAPE).count(),
            "{text}"
        );
    }
}

#[test]
fn numbers_match_their_constants() {
    let files = wefton_review::review_record::patch_max_files();
    let lines = wefton_review::review_record::patch_max_changed_lines();
    let reviewer_l1 = read("crates/mods/builtin/roles/reviewer.md");
    assert!(
        reviewer_l1.contains(&format!("<={files} files and <={lines} changed lines")),
        "reviewer L1 repair budget"
    );
    assert!(
        reviewer_l1.contains("test-file lines free")
            && reviewer_l1.contains("existing text files only"),
        "reviewer L1 repair scope"
    );
    let reviewer_l2 = read("crates/mods/builtin/details/reviewer.md");
    assert!(
        reviewer_l2.contains(&format!(
            "at most {files} files and at most {lines} changed lines"
        )),
        "reviewer L2 repair budget"
    );
    assert!(
        reviewer_l2.contains("Never change locks, stored formats, permissions, sandbox borders, or process termination."),
        "reviewer L2 repair exclusions"
    );
    let worker_l2 = read("crates/mods/builtin/details/worker.md");
    assert!(
        worker_l2.contains(&format!(
            "turn budget (default {})",
            wefton_messages::task_lifecycle::loopguard::DEFAULT_HOPS_MAX
        )),
        "worker L2 turn budget"
    );
    let dispatcher_l1 = read("crates/mods/builtin/roles/dispatcher.md");
    assert!(
        dispatcher_l1.contains(&format!(
            "Accept 0 to {} entry files",
            wefton_task_rules::brief_cap::MAX_BRIEF_ENTRIES
        )),
        "dispatcher L1 entry files"
    );
    let dispatch_skill = read("assets/skills/wefton-dispatch/SKILL.md");
    assert!(
        dispatch_skill.contains(&format!(
            "(0 to {})",
            wefton_task_rules::brief_cap::MAX_BRIEF_ENTRIES
        )),
        "dispatch skill entry files"
    );
    let core_dispatcher_l1 = read("crates/mods/core/roles/dispatcher.md");
    assert!(
        core_dispatcher_l1.contains(&format!(
            "(<={} skills)",
            wefton_contracts::dispatch_directives::DISPATCH_SKILLS_MAX
        )),
        "dispatcher L1 skills cap"
    );
    let core_dispatcher_l2 = read("crates/mods/core/details/dispatcher.md");
    assert!(
        core_dispatcher_l2.contains(&format!(
            "at most {} skills",
            wefton_contracts::dispatch_directives::DISPATCH_SKILLS_MAX
        )),
        "dispatcher L2 skills cap"
    );
}

#[test]
fn dispatcher_guidance_names_the_caller_tier() {
    let details = read("crates/mods/builtin/details/dispatcher.md");
    assert!(details.contains("--tier T0|T1|T2|T3"));
    let skill = read("assets/skills/wefton-dispatch/SKILL.md");
    assert!(skill.contains("For the first dispatch, the host records the tier from your line."));
}

#[test]
fn dispatch_lines_with_and_without_task_id_both_parse() {
    use wefton_contracts::dispatch_directives::{DispatchDirective, dispatch_decision_of};
    let plain = dispatch_decision_of("DISPATCH: seat w; tier T2; review full; reviewer any")
        .expect("the form the dispatcher is told parses");
    let with_id = dispatch_decision_of("DISPATCH t1: seat w; tier T2; review full; reviewer any")
        .expect("the task-id form parses");
    assert!(
        matches!(plain, DispatchDirective::Dispatch { ref tier, .. } if tier == "T2"),
        "{plain:?}"
    );
    assert!(
        matches!(with_id, DispatchDirective::Dispatch { ref tier, .. } if tier == "T2"),
        "{with_id:?}"
    );
    for (suffix, id) in [("", ""), (" t1", "t1")] {
        let line = format!("RETURN{suffix}: missing brief");
        assert!(
            matches!(dispatch_decision_of(&line), Ok(DispatchDirective::Return { task_id, reasons }) if task_id == id && reasons == "missing brief")
        );
        let line = format!("SEATS_NEEDED{suffix}: worker x2, reviewer x1");
        assert!(
            matches!(dispatch_decision_of(&line), Ok(DispatchDirective::SeatsNeeded { task_id, seats, tier }) if task_id == id && seats == vec![("worker".to_string(), 2), ("reviewer".to_string(), 1)] && tier.is_none())
        );
    }
    let skill = read("assets/skills/wefton-dispatch/SKILL.md");
    assert!(
        skill.contains("DISPATCH: seat <seat>"),
        "skill shows the told form"
    );
    assert!(
        skill.contains("the host also reads the same line with `<task-id>:`"),
        "skill says both are read"
    );
}

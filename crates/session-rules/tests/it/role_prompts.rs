use wefton_foundation::core_error::JsonValue;
use wefton_session_rules::l1_rules::{
    L1_MAX_BYTES, L1_MAX_RULE_BYTES, L1_MAX_RULES, L1_PRECEDENCE_LINE, L1_PRECEDENCE_LINE_NO_REPO,
    L2_PAGE_MAX_BYTES, parse_and_validate_l1,
};
use wefton_session_rules::role_prompts::{
    ALL_ROLE_PROFILES, DISPATCH_RULES_FILE, L2_TURN_HEADING, l2_details, l2_details_page,
    l2_in_first_turn, l2_pointer_line, profile, prompt,
};

#[path = "cjk.rs"]
mod cjk;
use cjk::is_cjk;

#[test]
fn selection_respects_role_and_exact_override_priority() {
    let limits = JsonValue::Object(
        [(
            "prompt_profiles".into(),
            JsonValue::Object(
                [
                    ("a1".into(), JsonValue::String("researcher".into())),
                    ("name".into(), JsonValue::String("dispatcher".into())),
                ]
                .into(),
            ),
        )]
        .into(),
    );
    assert_eq!(profile("worker", "a1", "name", &limits), Some("researcher"));
    assert_eq!(
        profile("engineer", "a2", "name", &limits),
        Some("dispatcher")
    );
    assert_eq!(profile("worker", "a2", "Name", &limits), Some("worker"));
    assert_eq!(
        profile("researcher", "a1", "name", &limits),
        Some("researcher")
    );
    assert_eq!(
        profile("dispatcher", "a1", "name", &limits),
        Some("dispatcher")
    );
    assert_eq!(profile("reviewer", "a1", "name", &limits), Some("reviewer"));
    assert_eq!(profile("leader", "a1", "name", &limits), None);

    let stale = JsonValue::Object(
        [(
            "prompt_profiles".into(),
            JsonValue::Object([("a1".into(), JsonValue::String("reviewer".into()))].into()),
        )]
        .into(),
    );
    assert_eq!(profile("worker", "a1", "name", &stale), Some("worker"));
}

#[test]
fn embedded_profiles_match_files() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mods");
    for profile in ["worker", "reviewer", "researcher", "dispatcher"] {
        let style =
            std::fs::read_to_string(root.join(format!("builtin/roles/{profile}.md"))).unwrap();
        let core = std::fs::read_to_string(root.join(format!("core/roles/{profile}.md"))).unwrap();
        assert!(!style.is_empty());
        assert!(!core.is_empty());
        assert_eq!(prompt(profile), Some(format!("{style}{core}")));
    }
    assert_eq!(prompt("leader"), None);
}

#[test]
fn role_prompts_state_each_role_rights() {
    // No role claims a fixed network state: every prompt points at the
    // `sources` line of the role context, which the host fills in from the
    // role's real right narrowed by the project policy.
    for role in [
        "worker",
        "reviewer",
        "researcher",
        "dispatcher",
        "integrator",
    ] {
        let text = prompt(role).unwrap();
        // The dispatcher sees only its pack folder; every other role is told what exists.
        assert_eq!(
            text.contains("Closed paths are absent")
                || text.contains("what the leader opened under /host exist here"),
            role != "dispatcher"
        );
        assert_eq!(
            text.contains("You see only your dispatch pack folder"),
            role == "dispatcher"
        );
        assert_eq!(
            text.contains("registered in the worker role"),
            role == "worker"
        );
        assert!(
            text.contains("network per the `sources` line"),
            "{role} must point at the sources line"
        );
        assert!(
            !text.to_lowercase().contains("network access is on"),
            "{role} must not claim a fixed network state"
        );
    }
    let researcher = prompt("researcher").unwrap();
    assert!(!researcher.contains("inside your worktree"));
    assert!(researcher.contains("host saves the reply"));
    assert!(researcher.contains("create, edit or delete no file anywhere"));
    let reviewer = prompt("reviewer").unwrap();
    assert!(reviewer.contains("wipes the copy after the verdict"));
    assert!(reviewer.contains("Each review starts in a fresh conversation"));
    let dispatcher = prompt("dispatcher").unwrap();
    assert!(dispatcher.contains("create, edit or delete no file"));
}

#[test]
fn integrator_prompts_say_a_resolution_is_final() {
    // A real integrator turn stored a placeholder as its first resolve and
    // could not replace it; both prompt layers must say the first accepted
    // content is kept.
    for text in [
        prompt("integrator").unwrap().to_owned(),
        l2_details("integrator").unwrap(),
    ] {
        assert!(text.contains("never replaces it"), "{text}");
        assert!(text.contains("never a test value"), "{text}");
        assert!(text.contains("`base`, `current` and `incoming`"), "{text}");
        assert!(text.contains("git cat-file -p <id>"), "{text}");
    }
}

#[test]
fn role_prompts_shared_l2_block_identical() {
    let block = |role| {
        let text = l2_details(role).unwrap();
        let start = text.find("## Shared rules").unwrap();
        let end = text[start + 1..].find("\n## ").unwrap() + start + 1;
        text[start..end].to_owned()
    };
    for role in ["reviewer", "researcher", "dispatcher"] {
        assert_eq!(block("worker"), block(role));
    }
}

#[test]
fn role_prompts_lf_no_bom() {
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let text = prompt(role).unwrap();
        let bytes = text.as_bytes();
        assert!(!bytes.contains(&b'\r'));
        assert!(!bytes.starts_with(&[0xef, 0xbb, 0xbf]));
    }
}

#[test]
fn dispatcher_prompt_defines_host_lines() {
    let text = prompt("dispatcher").unwrap();
    for expected in [
        "wefton dispatch decide --seat <agent> --tier <T0|T1|T2|T3> --review <none|sampled|full> --reviewer <agent|any>",
        "wefton dispatch decide --return \"<reasons>\"",
        "wefton dispatch decide --seats-needed",
        "BRIEF PASS + CAN START (busy ok)",
        "never open seats",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
    let details = l2_details("dispatcher").unwrap();
    for line in [
        "DISPATCH: seat <agent>; tier <T0|T1|T2|T3>; review <none|sampled|full>; reviewer <agent|any>",
        "RETURN: <reasons on one line>",
        "SEATS_NEEDED: <role> x<count>[, <role> x<count>]",
        "--seats-needed \"<role> x<count>[, <role> x<count>]; tier <T0|T1|T2|T3>\"",
        "`CAN START` or `CANNOT` with the reason",
    ] {
        assert!(details.contains(line), "missing {line}");
    }
    assert!(!text.contains("BRIEF:") && !details.contains("BRIEF:"));
    assert!(!text.contains("starts nothing"));
}

#[test]
fn shared_block_lists_dispatch_live_words() {
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let l1 = prompt(role).unwrap();
        for word in ["DISPATCH", "RETURN", "SEATS_NEEDED"] {
            assert!(l1.contains(word), "{role} L1 missing {word}");
        }
        let l2 = l2_details(role).unwrap();
        let start = l2.find("## Shared rules").unwrap();
        let end = l2[start + 1..].find("\n## ").unwrap() + start + 1;
        let block = &l2[start..end];
        for word in [
            "DISPATCH",
            "RETURN",
            "SEATS_NEEDED",
            "every role except the dispatcher proposes and never dispatches",
        ] {
            assert!(block.contains(word), "{role} L2 missing {word}");
        }
    }
}

#[test]
fn worker_profile_and_engineer_alias() {
    let empty = JsonValue::Null;
    assert_eq!(profile("worker", "a", "b", &empty), Some("worker"));
    assert_eq!(profile("engineer", "a", "b", &empty), Some("worker"));
    assert_eq!(prompt("engineer"), prompt("worker"));
    let limits = JsonValue::Object(
        [(
            "prompt_profiles".into(),
            JsonValue::Object([("a".into(), JsonValue::String("engineer".into()))].into()),
        )]
        .into(),
    );
    assert_eq!(profile("worker", "a", "b", &limits), Some("worker"));
}

#[test]
fn prompts_are_domain_neutral() {
    let precedence_lower = L1_PRECEDENCE_LINE.to_lowercase();
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let text = prompt(role)
            .unwrap()
            .to_lowercase()
            .replace(&precedence_lower, "")
            .replace("<code>", "");
        let text = if role == "worker" {
            text.replace(
                "commit on your assigned branch, never main. keep it clean. linux reads the commit. windows: put `tip=<sha, 12+ hex>` in your final `task_report` line. no tip for partials or blockers.",
                "",
            )
            .replace("ordered work is not too big: do and commit each step.", "")
        } else {
            text
        };
        for forbidden in [
            "code",
            "codebase",
            "compile",
            "cargo",
            "commit",
            "repository",
            "repo",
            "lockfile",
            "unit test",
            "product code",
        ] {
            let words: Vec<_> = text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect();
            let needle: Vec<_> = forbidden.split_whitespace().collect();
            assert!(
                !words.windows(needle.len()).any(|w| w == needle),
                "{role}: {forbidden}"
            );
        }
    }
}

#[test]
fn worker_prompt_binds_completed_write_report_to_own_branch() {
    let worker = prompt("worker").unwrap();
    assert!(worker.contains("Commit on your assigned branch, never main."));
    assert!(worker.contains("Linux reads the commit."));
    assert!(worker.contains("Windows: put `tip=<SHA, 12+ hex>` in your final `TASK_REPORT` line."));
    assert!(worker.contains("Blocked: `wefton task ask \"<need>\"`, no TASK_REPORT."));
    assert!(worker.contains("TASK_REPORT <task-id>: <status> <one-sentence result>"));
    assert!(worker.contains("Use COMPLETE for finished work, PARTIAL if work remains."));
}

#[test]
fn reviewer_repair_rule_counts_test_files_without_charging_their_lines() {
    let text = prompt("reviewer").unwrap();
    assert!(text.contains("<=3 files and <=60 changed lines"));
    assert!(text.contains("test-file lines free"));
    assert!(text.contains("existing text files only"));
}

#[test]
fn shipped_l1_prompts_satisfy_hard_bounds_and_pointer() {
    for role in ALL_ROLE_PROFILES {
        let text = prompt(role).unwrap();
        assert!(text.len() <= L1_MAX_BYTES, "{role} is {} bytes", text.len());
        let doc = parse_and_validate_l1(&text).expect(role);
        assert!(doc.rules.len() <= L1_MAX_RULES);
        for rule in &doc.rules {
            assert!(rule.line_bytes <= L1_MAX_RULE_BYTES, "{role} {}", rule.id);
        }
        // The dispatcher never sees the repository, so its order names no repository file.
        if role == "dispatcher" {
            assert!(text.starts_with(L1_PRECEDENCE_LINE_NO_REPO));
            assert!(
                !text.contains("AGENTS.md"),
                "{role} names a file it cannot see"
            );
        } else {
            assert!(text.starts_with(L1_PRECEDENCE_LINE));
        }
        // Where the full details (L2) are: the command only where the sandbox reaches wefton
        // (worker), a file in the pack folder (dispatcher), the first turn (reviewer, researcher).
        let cmd = match role {
            "dispatcher" => DISPATCH_RULES_FILE.to_string(),
            "reviewer" | "researcher" => L2_TURN_HEADING.to_string(),
            _ => format!("wefton context show --role {role}"),
        };
        assert!(text.contains(&cmd), "{role} missing L2 pointer");
        let pointer = l2_pointer_line(role).unwrap();
        assert!(pointer.contains(&cmd), "{pointer}");
        // The integrator reaches wefton like the worker does: its only writes are
        // `wefton review integrate` requests, so it fetches L2 on demand too.
        if role != "worker" && role != "integrator" {
            assert!(!text.contains("wefton context show"), "{role}: {text}");
            assert!(!pointer.contains("wefton context show"), "{pointer}");
        }
        assert_eq!(
            l2_in_first_turn(role),
            matches!(role, "reviewer" | "researcher")
        );
    }
    for role in ["worker", "reviewer", "researcher"] {
        let text = prompt(role).unwrap();
        assert!(text.contains("Only a password, a secret, a signature or trusting an unchecked program needs the person."));
        assert!(!text.chars().any(is_cjk), "{role} L1 must carry no Chinese");
        assert!(
            text.contains(
                "Ask the leader, who knows what the person has allowed, before paid calls"
            ),
            "{role} L1 must carry who-decides safety rule without L2 fetch"
        );
    }
    let leader = include_str!("../../../../assets/skills/wefton-leader/SKILL.md");
    assert!(leader.contains("Answer such questions from what the person has allowed, and ask the person in your conversation when that is not known."));
    assert_eq!(l2_details("leader"), None);
    assert_eq!(l2_pointer_line("leader"), None);
}

#[test]
fn scoped_page_refuses_a_hint_that_leaves_only_part_of_the_first_character() {
    use wefton_session_rules::role_prompts::l2_details_page_for;
    let mut texts = wefton_mods::core::builtin_texts().clone();
    texts.details.insert("shared".into(), "…".repeat(4000));
    let page = |agent: &str| {
        l2_details_page_for(
            &texts,
            "worker",
            0,
            L2_PAGE_MAX_BYTES,
            &[("agent", Some(agent))],
        )
    };
    let initial = page("a").unwrap();
    // The probe reserves two offsets as wide as the total, and a newline.
    let hint = initial.next_page_hint.unwrap().len()
        + 1
        + 2 * (initial.total_bytes.to_string().len()
            - initial.next_offset.unwrap().to_string().len());
    let agent = "a".repeat(L2_PAGE_MAX_BYTES - hint);
    let err = page(&agent).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l2_page_cap_too_small".into())
    );
    assert_eq!(page(&agent[2..]).unwrap().next_offset, Some(3));
}

#[test]
fn l2_details_pages_respect_8kib_cap_and_reconstruct_body() {
    for role in ALL_ROLE_PROFILES {
        let full = l2_details(role).unwrap();
        let mut rebuilt = String::new();
        let mut offset = 0usize;
        let mut pages = 0usize;
        loop {
            let page = l2_details_page(role, offset, L2_PAGE_MAX_BYTES).unwrap();
            assert!(
                page.text.len() <= L2_PAGE_MAX_BYTES,
                "{role} page {pages} exceeded {} bytes: {}",
                L2_PAGE_MAX_BYTES,
                page.text.len()
            );
            assert_eq!(page.bytes, page.text.len());
            pages += 1;
            if let Some(next) = page.next_offset {
                assert!(page.text.contains(&format!("--offset {next}")));
                assert!(page.next_page_hint.is_some());
                assert!(next > offset);
                rebuilt.push_str(&page.text[..(next - offset)]);
                offset = next;
            } else {
                assert!(page.next_page_hint.is_none());
                rebuilt.push_str(&page.text);
                break;
            }
            assert!(pages <= 8, "too many pages for {role}");
        }
        assert_eq!(
            rebuilt, full,
            "{role} L2 pagination lost or duplicated bytes"
        );
        assert!(
            pages >= 2,
            "{role} full L2 ({} B) should span >1 page",
            full.len()
        );
    }
}

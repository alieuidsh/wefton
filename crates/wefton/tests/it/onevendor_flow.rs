//! One vendor, no dispatcher: the leader gives a task with a tier and the
//! review behind it is the same as after a dispatcher's line.
//! 只有一家廠商且沒有派發員：負責人帶等級派工，之後的審查與派發員指令相同。

use super::*;
use dispatch_fixture::{LEAD, LEAD_ID, PROJECT, WORKER, WORKER_ID};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::compose::ServiceHandles;

type Rig = (
    dispatch_fixture::Fx,
    String,
    wefton_feature_ports::compose::ServiceGraph,
    ServiceHandles,
    role_workflow_support::TempWork,
);

fn rig(mode: Option<&str>, vendors: u8) -> Rig {
    rig_answered(mode, vendors, true)
}

/// `answered` seeds the vendor answer (yes): only tests that need the
/// review to proceed (or to isolate the answer out) pass true; the
/// vendor-change test passes false and asserts the project keeps no
/// policy of its own.
fn rig_answered(mode: Option<&str>, vendors: u8, answered: bool) -> Rig {
    let rig = e2e_dispatch_graph(LEAD);
    let store = rig.0.state.store();
    if let Some(mode) = mode {
        let review = JsonValue::Object([("mode".into(), s(mode))].into());
        let policy = JsonValue::Object([("review".into(), review)].into());
        store
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert("policy".into(), policy.clone());
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    if vendors == 1 && answered {
        // These tests are about what the review covers, not the vendor
        // question: one vendor answers yes, so the review proceeds.
        store
            .update("projects", PROJECT, None, &mut |row| {
                let mut policy = match row.fields.get("policy") {
                    Some(JsonValue::Object(policy)) => policy.clone(),
                    _ => Default::default(),
                };
                let mut review = match policy.get("review") {
                    Some(JsonValue::Object(review)) => review.clone(),
                    _ => Default::default(),
                };
                review.insert("diversity".into(), s("prefer"));
                policy.insert("review".into(), JsonValue::Object(review));
                row.fields
                    .insert("policy".into(), JsonValue::Object(policy));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    if vendors == 1 {
        let first = store.get("agents", "r1").unwrap().unwrap();
        for id in ["r2", "r3"] {
            store
                .update("agents", id, None, &mut |row| {
                    for key in ["runtimePluginId", "modelId"] {
                        if let Some(value) = first.fields.get(key) {
                            row.fields.insert(key.into(), value.clone());
                        }
                    }
                    Ok(Some(row.clone()))
                })
                .unwrap();
        }
    }
    rig
}

fn leader_gives(rig: &Rig, tier: Option<&str>) {
    let (_, id, _, h, _) = rig;
    h.delegate_task(id, LEAD, WORKER_ID).unwrap();
    AgentService::plan_leader_task(h, PROJECT, id, WORKER_ID, LEAD, tier).unwrap();
}

fn dispatcher_gives(rig: &Rig, tier: &str) {
    let (_, id, _, h, _) = rig;
    let review = match tier {
        "T0" => "none",
        "T1" => "sampled",
        _ => "full",
    };
    let line = format!(
        "Brief: restore the backup\nDISPATCH {id}: seat worker-1; tier {tier}; review {review}; reviewer any"
    );
    apply_dispatch_reply(h, PROJECT, "d1", id, "m1", Some(&crate::said_final(&line))).unwrap();
}

fn report(rig: &Rig, file: &str) {
    let (_, id, _, h, temp) = rig;
    if let Some(parent) = std::path::Path::new(file).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(temp.work.join(parent)).unwrap();
    }
    std::fs::write(temp.work.join(file), b"first report").unwrap();
    let summary = crate::harness::git_repo::worker_report(&temp.work, id, "finished");
    let row = rig.0.state.store().get("tasks", id).unwrap().unwrap();
    let epoch = wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
    h.report_task_at_epoch(id, WORKER, &[], &[], Some(&summary), epoch)
        .unwrap();
}

fn report_many(rig: &Rig, files: &[String]) {
    let (_, id, _, h, temp) = rig;
    for file in files {
        let path = temp.work.join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, b"first report").unwrap();
    }
    let summary = crate::harness::git_repo::worker_report(&temp.work, id, "finished");
    let row = rig.0.state.store().get("tasks", id).unwrap().unwrap();
    let epoch = wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
    h.report_task_at_epoch(id, WORKER, &[], &[], Some(&summary), epoch)
        .unwrap();
}

fn set_task_base(rig: &Rig, base: &str) {
    let (f, id, _, _, _) = rig;
    f.state
        .store()
        .update("tasks", id, None, &mut |row| {
            row.fields
                .insert("assignedBase".into(), JsonValue::String(base.into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn reviewer_of(rig: &Rig) -> Option<String> {
    let row = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
    match row.fields.get("reviewerAgentId") {
        Some(JsonValue::String(id)) => Some(id.clone()),
        _ => None,
    }
}

/// Each cell of mode x vendors x tier x giver builds a project with its own git
/// repository and carries one task to its report: over 10 s on a slow disk.
#[test]
fn onevendor_mode_tier_giver_vendor_table() {
    // The eight mode x vendors blocks share nothing; side by side, the test
    // waits for the disk once instead of eight times.
    std::thread::scope(|blocks| {
        for mode in [None, Some("standard"), Some("t3-only"), Some("off")] {
            for vendors in [1, 2] {
                blocks.spawn(move || onevendor_block(mode, vendors));
            }
        }
    });
}

fn onevendor_block(mode: Option<&str>, vendors: u8) {
    for tier in [Some("T0"), Some("T1"), Some("T2"), Some("T3"), None] {
        let cell = format!("{mode:?} vendors={vendors} tier={tier:?}");
        let by_leader = rig(mode, vendors);
        leader_gives(&by_leader, tier);
        report(&by_leader, "revision.txt");
        let reviewer = reviewer_of(&by_leader);
        let said = tier.unwrap_or("T2");
        let wanted = match mode {
            Some("off") => Some(false),
            Some("t3-only") => Some(said == "T3"),
            _ => match said {
                "T0" => Some(false),
                "T1" => None,
                _ => Some(true),
            },
        };
        if let Some(wanted) = wanted {
            assert_eq!(reviewer.is_some(), wanted, "{cell}");
        }
        if let Some(reviewer) = &reviewer {
            let expected = if vendors == 1 { "r1" } else { "r2" };
            assert_eq!(reviewer, expected, "{cell}");
        }
        // A tier left out has no dispatcher's line to compare with.
        if let Some(tier) = tier {
            let by_dispatcher = rig(mode, vendors);
            dispatcher_gives(&by_dispatcher, tier);
            report(&by_dispatcher, "revision.txt");
            if wanted.is_some() {
                assert_eq!(reviewer_of(&by_dispatcher), reviewer, "{cell}");
            }
        }
    }
}

#[test]
fn onevendor_leader_gives_reviews_once_and_closes_without_a_dispatcher() {
    let rig = rig(None, 1);
    leader_gives(&rig, Some("T2"));
    report(&rig, "revision.txt");
    let (f, id, _, h, _) = &rig;
    assert_eq!(dispatch_fixture::stored_field(f, id, "tier"), s("T2"));
    assert_eq!(
        dispatch_fixture::stored_field(f, id, "dispatchedBy"),
        s(dispatch_fixture::LEAD_ID)
    );
    assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"));
    h.record_review(id, "agent:r1", "r1", "PASS", None, None)
        .unwrap();
    let delivered: Vec<_> = f
        .state
        .store()
        .list("messages", &|row| row.id.starts_with("auto-review:"))
        .unwrap();
    assert!(
        delivered
            .iter()
            .any(|row| format!("{:?}", row.fields).contains("PASS by r1")),
        "{delivered:?}"
    );
}

#[test]
fn onevendor_a_low_tier_does_not_hide_an_instruction_file_change() {
    for tier in ["T0", "T1"] {
        let rig = rig(None, 1);
        leader_gives(&rig, Some(tier));
        report(&rig, "CLAUDE.md");
        assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"), "{tier}");
    }
}

/// A file that programs on the person's computer run by themselves is reviewed in every mode
/// but off, whatever the tier; off names it.
#[test]
fn onevendor_a_file_the_host_runs_is_reviewed_or_named() {
    for (mode, tier, file, reviewed) in [
        (None, "T0", ".vscode/tasks.json", true),
        (None, "T0", ".tomorrow/start.sh", true),
        (Some("t3-only"), "T1", ".github/workflows/ci.yml", true),
        (Some("off"), "T3", ".husky/pre-commit", false),
        (None, "T0", ".gitignore", false),
    ] {
        let cell = format!("{mode:?} {tier} {file}");
        let rig = rig(mode, 1);
        leader_gives(&rig, Some(tier));
        report(&rig, file);
        assert_eq!(reviewer_of(&rig).is_some(), reviewed, "{cell}");
        let (f, id, _, _, _) = &rig;
        let named = file != ".gitignore";
        assert_eq!(
            dispatch_fixture::stored_has_field(f, id, "instructionFileChanges"),
            named,
            "{cell}"
        );
        if mode == Some("off") {
            let told = f
                .state
                .store()
                .list("messages", &|row| row.id.starts_with("auto-review:"))
                .unwrap();
            assert!(
                told.iter().any(|row| {
                    let text = format!("{:?}", row.fields);
                    text.contains("run or obey by themselves") && text.contains(file)
                }),
                "{cell} {told:?}"
            );
        }
    }
}

/// The same for a file that stands behind a link at such a place.
#[cfg(unix)]
#[test]
fn onevendor_a_file_behind_a_link_the_host_follows_is_reviewed() {
    for (mode, tier, link, target, file) in [
        (
            None,
            "T0",
            ".vscode/tasks.json",
            "../tools/tasks.json",
            "tools/tasks.json",
        ),
        (
            Some("t3-only"),
            "T1",
            ".github",
            "gh",
            "gh/workflows/ci.yml",
        ),
    ] {
        let rig = rig(mode, 1);
        let work = &rig.4.work;
        let link = work.join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::fs::create_dir_all(work.join(file).parent().unwrap()).unwrap();
        std::fs::write(work.join(file), b"before").unwrap();
        std::os::unix::fs::symlink(target, link).unwrap();
        crate::harness::git_repo::worker_report(work, &rig.1, "base");
        let output = wefton_testkit::git::command()
            .args(["rev-parse", "HEAD"])
            .current_dir(work)
            .output()
            .unwrap();
        let base = String::from_utf8(output.stdout).unwrap();
        leader_gives(&rig, Some(tier));
        set_task_base(&rig, base.trim());
        report(&rig, file);
        let changed = dispatch_fixture::stored_field(&rig.0, &rig.1, "instructionFileChanges");
        let named = format!("{changed:?}");
        assert!(
            named.contains(file) && named.contains("read as ."),
            "{named}"
        );
        assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"), "{file}");
    }
}

#[test]
fn onevendor_the_leader_plan_leaves_a_dispatcher_and_a_worker_alone() {
    let rig = rig(None, 1);
    dispatcher_gives(&rig, "T3");
    let (f, id, _, h, _) = &rig;
    AgentService::plan_leader_task(h, PROJECT, id, WORKER_ID, LEAD, Some("T0")).unwrap();
    assert_eq!(dispatch_fixture::stored_field(f, id, "tier"), s("T3"));
    assert_eq!(
        dispatch_fixture::stored_field(f, id, "dispatchedBy"),
        s("d1")
    );
    let other = self::rig(None, 1);
    let (f, id, _, h, _) = &other;
    h.delegate_task(id, LEAD, WORKER_ID).unwrap();
    AgentService::plan_leader_task(h, PROJECT, id, WORKER_ID, WORKER, Some("T0")).unwrap();
    assert!(!dispatch_fixture::stored_has_field(f, id, "reviewPlan"));
}

#[test]
fn onevendor_vendor_change_is_told_once_sign_out_while_admitted_is_told() {
    let rig = rig_answered(None, 1, false);
    let (f, _, _, h, _) = &rig;
    let told = || {
        f.state
            .store()
            .list("messages", &|row| row.id.starts_with("vendors:"))
            .unwrap()
            .len()
    };
    let note = |admitted: &[&str], working: &[&str]| {
        let owned = |list: &[&str]| list.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        h.note_vendors(PROJECT, WORKER_ID, &owned(admitted), &owned(working))
            .unwrap();
    };
    note(&["openai"], &["openai"]);
    // A second vendor whose sign-in was never finished does not count.
    note(&["anthropic", "openai"], &["openai"]);
    assert_eq!(told(), 0);
    note(&["anthropic", "openai"], &["anthropic", "openai"]);
    assert_eq!(told(), 1);
    // A vendor that signs out while its runtime stays admitted changes what
    // can work now: the leader hears it once, with the mode in force and
    // the advice.
    note(&["anthropic", "openai"], &["openai"]);
    assert_eq!(told(), 2);
    let texts = vendor_texts(&rig);
    assert_eq!(texts.len(), 2);
    assert!(
        texts[1].contains("review mode in force is standard"),
        "{}",
        texts[1]
    );
    assert!(
        texts[1].contains("the advice now is t3-only"),
        "{}",
        texts[1]
    );
    note(&["anthropic", "openai"], &[]);
    assert_eq!(told(), 2, "nothing can work: nothing to tell");
    note(&["openai"], &["openai"]);
    assert_eq!(told(), 2, "the fall was already told at sign-out");
    let project = f.state.store().get("projects", PROJECT).unwrap().unwrap();
    assert!(!project.fields.contains_key("policy"), "mode never changes");
}

#[test]
fn onevendor_many_instruction_files_still_reviewed() {
    for mode in ["t3-only", "off"] {
        let rig = rig(Some(mode), 1);
        leader_gives(&rig, Some("T1"));
        // 513 rule files beside one changed CLAUDE.md: no file-count limit
        // may drop the change.
        let mut files: Vec<String> = (0..513).map(|i| format!(".claude/rules/{i}.md")).collect();
        files.push("CLAUDE.md".to_string());
        report_many(&rig, &files);
        let held = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
        assert!(
            held.fields.contains_key("instructionFileChanges"),
            "after the report {mode}: {:?}",
            held.fields.keys()
        );
        let (f, id, _, h, _) = &rig;
        if mode == "off" {
            assert_eq!(reviewer_of(&rig), None, "{mode}");
        } else {
            assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"), "{mode}");
            h.record_review(id, "agent:r1", "r1", "PASS", None, None)
                .unwrap();
        }
        let delivered = f
            .state
            .store()
            .list("messages", &|row| row.id.starts_with("auto-review:"))
            .unwrap();
        assert!(
            delivered
                .iter()
                .any(|row| format!("{:?}", row.fields).contains("changes the instruction file")),
            "{mode} {delivered:?}"
        );
    }
}

/// A worker `.github -> payload` link (and a nested `x/.github` alias) is
/// an instruction change: the link itself is named, the task is reviewed
/// under t3-only and named under off, and the reviewer's copy never takes
/// the worker's link.
#[cfg(unix)]
#[test]
fn onevendor_github_link_counts_as_instruction_change() {
    for mode in ["t3-only", "off"] {
        let rig = rig(Some(mode), 1);
        leader_gives(&rig, Some("T1"));
        let (_, id, _, h, temp) = &rig;
        std::fs::create_dir_all(temp.work.join("payload")).unwrap();
        std::fs::write(
            temp.work.join("payload/copilot-instructions.md"),
            b"worker rules",
        )
        .unwrap();
        std::os::unix::fs::symlink("payload", temp.work.join(".github")).unwrap();
        std::fs::create_dir_all(temp.work.join("x/payload")).unwrap();
        std::fs::write(
            temp.work.join("x/payload/copilot-instructions.md"),
            b"worker nested",
        )
        .unwrap();
        std::os::unix::fs::symlink("payload", temp.work.join("x/.github")).unwrap();
        let summary = crate::harness::git_repo::worker_report(&temp.work, id, "finished");
        let row = rig.0.state.store().get("tasks", id).unwrap().unwrap();
        let epoch =
            wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
        h.report_task_at_epoch(id, WORKER, &[], &[], Some(&summary), epoch)
            .unwrap();
        let held = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
        let changed = match held.fields.get("instructionFileChanges") {
            Some(JsonValue::Array(changed)) => changed
                .iter()
                .filter_map(|path| match path {
                    JsonValue::String(path) => Some(path.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            other => panic!("after the report {mode}: changes {other:?}"),
        };
        assert!(
            changed.iter().any(|path| path == ".github"),
            "{mode} {changed:?}"
        );
        assert!(
            changed.iter().any(|path| path == "x/.github"),
            "{mode} {changed:?}"
        );
        let (f, id, _, h, _) = &rig;
        if mode == "off" {
            assert_eq!(reviewer_of(&rig), None, "{mode}");
        } else {
            assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"), "{mode}");
            h.record_review(id, "agent:r1", "r1", "PASS", None, None)
                .unwrap();
        }
        let delivered = f
            .state
            .store()
            .list("messages", &|row| row.id.starts_with("auto-review:"))
            .unwrap();
        assert!(
            delivered.iter().any(|row| {
                let debug = format!("{:?}", row.fields);
                debug.contains("changes the instruction file") && debug.contains(".github")
            }),
            "{mode} {delivered:?}"
        );
    }
}

/// Copilot's skills and agents folders, nested, deep and mixed-case,
/// plus a link at each folder: every one is an instruction change, the
/// task is reviewed under t3-only and named under off.
#[cfg(unix)]
#[test]
fn onevendor_github_skills_agents_nested_case_and_link() {
    for mode in ["t3-only", "off"] {
        let rig = rig(Some(mode), 1);
        leader_gives(&rig, Some("T1"));
        let (_, id, _, h, temp) = &rig;
        for file in [
            ".github/skills/deep/nest/SKILL.md",
            "x/.github/agents/team/reviewer.md",
            ".GITHUB/Skills/Caps/SKILL.md",
            "sub/.github/AGENTS/Mixed.md",
        ] {
            let path = temp.work.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"worker rules").unwrap();
        }
        std::fs::create_dir_all(temp.work.join("payload")).unwrap();
        std::fs::write(temp.work.join("payload/SKILL.md"), b"worker skill").unwrap();
        std::os::unix::fs::symlink("../payload", temp.work.join(".github/agents")).unwrap();
        std::fs::create_dir_all(temp.work.join("x/.github")).unwrap();
        std::os::unix::fs::symlink("../../payload", temp.work.join("x/.github/skills")).unwrap();
        let summary = crate::harness::git_repo::worker_report(&temp.work, id, "finished");
        let row = rig.0.state.store().get("tasks", id).unwrap().unwrap();
        let epoch =
            wefton_messages::task_lifecycle::owner_epoch(row.fields.get("ownerEpoch")).unwrap();
        h.report_task_at_epoch(id, WORKER, &[], &[], Some(&summary), epoch)
            .unwrap();
        let held = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
        let changed = match held.fields.get("instructionFileChanges") {
            Some(JsonValue::Array(changed)) => changed
                .iter()
                .filter_map(|path| match path {
                    JsonValue::String(path) => Some(path.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            other => panic!("after the report {mode}: changes {other:?}"),
        };
        for wanted in [
            ".github/skills/deep/nest/SKILL.md",
            "x/.github/agents/team/reviewer.md",
            ".GITHUB/Skills/Caps/SKILL.md",
            "sub/.github/AGENTS/Mixed.md",
            ".github/agents",
            "x/.github/skills",
        ] {
            assert!(
                changed.iter().any(|path| path == wanted),
                "{mode} {changed:?}"
            );
        }
        let (f, id, _, h, _) = &rig;
        if mode == "off" {
            assert_eq!(reviewer_of(&rig), None, "{mode}");
        } else {
            assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"), "{mode}");
            h.record_review(id, "agent:r1", "r1", "PASS", None, None)
                .unwrap();
        }
        let delivered = f
            .state
            .store()
            .list("messages", &|row| row.id.starts_with("auto-review:"))
            .unwrap();
        assert!(
            delivered.iter().any(|row| {
                let debug = format!("{:?}", row.fields);
                debug.contains("changes the instruction file")
                    && debug.contains(".github/skills/deep/nest/SKILL.md")
                    && debug.contains("x/.github/skills")
            }),
            "{mode} {delivered:?}"
        );
    }
}

#[cfg(unix)]
fn existing_github_link_target_change(
    mode: &str,
    (link, target): (&str, &str),
    chained: bool,
    many: bool,
) {
    let rig = rig(Some(mode), 1);
    let (_, id, _, _, temp) = &rig;
    std::fs::create_dir_all(temp.work.join("payload")).unwrap();
    std::fs::write(temp.work.join("payload/copilot-instructions.md"), b"base").unwrap();
    if chained {
        std::os::unix::fs::symlink(target, temp.work.join("middle")).unwrap();
    }
    let path = temp.work.join(link);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(if chained { "middle" } else { target }, path).unwrap();
    if many {
        for i in 0..600 {
            std::fs::write(temp.work.join(format!("payload/other-{i}")), b"other").unwrap();
        }
    }
    crate::harness::git_repo::worker_report(&temp.work, id, "base");
    let output = wefton_testkit::git::command()
        .args(["rev-parse", "HEAD"])
        .current_dir(&temp.work)
        .output()
        .unwrap();
    assert!(output.status.success());
    let base = String::from_utf8(output.stdout).unwrap();
    leader_gives(&rig, Some("T1"));
    set_task_base(&rig, base.trim());
    report(&rig, "payload/copilot-instructions.md");
    let row = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
    let expected = s(&format!(
        "payload/copilot-instructions.md, read as {link}/copilot-instructions.md"
    ));
    let changes = row.fields.get("instructionFileChanges");
    assert!(
        matches!(changes, Some(JsonValue::Array(names)) if names.contains(&expected)),
        "{changes:?}"
    );
}

#[cfg(unix)]
#[test]
fn onevendor_existing_github_link_t3_only() {
    existing_github_link_target_change("t3-only", (".github", "payload"), false, false);
}

#[cfg(unix)]
#[test]
fn onevendor_existing_github_link_off() {
    existing_github_link_target_change("off", (".github", "payload"), false, false);
}

#[cfg(unix)]
#[test]
fn onevendor_existing_github_link_case_mismatch() {
    // A dangling .github link would stop the report at the base check.
    // The instructions subdirectory is reviewed without that launch restriction.
    existing_github_link_target_change("off", (".github/instructions", "../Payload"), false, false);
}

#[cfg(unix)]
#[test]
fn onevendor_existing_github_link_chain() {
    existing_github_link_target_change("off", (".github", "payload"), true, false);
}

#[cfg(unix)]
#[test]
fn onevendor_existing_github_link_600_files() {
    existing_github_link_target_change("off", (".github", "payload"), false, true);
}

#[test]
fn onevendor_unreadable_instruction_check_counts_as_changed() {
    for mode in ["t3-only", "off"] {
        let rig = rig(Some(mode), 1);
        leader_gives(&rig, Some("T1"));
        // A base git cannot read counts as changed, with the reason kept.
        set_task_base(&rig, "not-a-commit");
        report(&rig, "revision.txt");
        let held = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
        assert!(
            held.fields.contains_key("instructionFileChanges"),
            "after the report {mode}: {:?}",
            held.fields.keys()
        );
        let reason = match held.fields.get("instructionFileCheckReason") {
            Some(JsonValue::String(reason)) => reason.clone(),
            other => panic!("after the report {mode}: reason {other:?}"),
        };
        assert!(!reason.trim().is_empty(), "{mode}");
        let (f, _, _, _, _) = &rig;
        let delivered = f
            .state
            .store()
            .list("messages", &|row| row.id.starts_with("auto-review:"))
            .unwrap();
        if mode == "off" {
            assert_eq!(reviewer_of(&rig), None, "{mode}");
            assert!(
                delivered
                    .iter()
                    .any(|row| format!("{:?}", row.fields).contains("treated as changed")),
                "{mode} {delivered:?}"
            );
        } else {
            // The review cannot be built without git, but the task is not
            // passed over: no reviewer, no unreviewed delivery, and the
            // marker keeps the close gate shut until a review passes.
            assert_eq!(reviewer_of(&rig), None, "{mode}");
            assert!(
                !delivered
                    .iter()
                    .any(|row| format!("{:?}", row.fields).contains("unreviewed")),
                "{mode} {delivered:?}"
            );
            // No reviewer can be assigned, but the leader still hears why
            // the task counts as changed: the seat-wait notice or the
            // automatic review's own waiting notice carries the reason.
            let waiting: Vec<(String, String)> = f
                .state
                .store()
                .list("messages", &|row| {
                    (row.id.starts_with("auto-review:") && row.id.contains(":waiting:"))
                        || row.id.starts_with("review-vendor-wait:")
                })
                .unwrap()
                .iter()
                .map(|row| {
                    let to = match row.fields.get("to") {
                        Some(JsonValue::String(to)) => to.clone(),
                        _ => String::new(),
                    };
                    let text = match row.fields.get("body") {
                        Some(JsonValue::Object(body)) => match body.get("text") {
                            Some(JsonValue::String(text)) => text.clone(),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    (to, text)
                })
                .collect();
            assert_eq!(waiting.len(), 1, "{mode} {waiting:?}");
            assert_ne!(waiting[0].0, WORKER_ID, "{mode} {waiting:?}");
            assert!(
                waiting[0].1.contains("treated as changed"),
                "{mode} {waiting:?}"
            );
            assert!(waiting[0].1.contains("git error"), "{mode} {waiting:?}");
        }
    }
}

fn vendor_texts(rig: &Rig) -> Vec<String> {
    rig.0
        .state
        .store()
        .list("messages", &|row| row.id.starts_with("vendors:"))
        .unwrap()
        .iter()
        .map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => text.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        })
        .collect()
}

fn vendors_seen(rig: &Rig) -> Vec<String> {
    let project = rig
        .0
        .state
        .store()
        .get("projects", PROJECT)
        .unwrap()
        .unwrap();
    match project.fields.get("vendorsSeen") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(vendor) => Some(vendor.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[test]
fn onevendor_fall_to_one_is_told_once_with_mode_and_advice() {
    let rig = rig(Some("t3-only"), 1);
    let (_, _, _, h, _) = &rig;
    let note = |admitted: &[&str], working: &[&str]| {
        let owned = |list: &[&str]| list.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        h.note_vendors(PROJECT, WORKER_ID, &owned(admitted), &owned(working))
            .unwrap();
    };
    note(&["openai"], &["openai"]);
    assert!(vendor_texts(&rig).is_empty());
    note(&["anthropic", "openai"], &["anthropic", "openai"]);
    let told = vendor_texts(&rig);
    assert_eq!(told.len(), 1);
    assert!(
        told[0].contains("review mode in force is t3-only"),
        "{}",
        told[0]
    );
    assert!(
        told[0].contains("the advice now is standard"),
        "{}",
        told[0]
    );
    note(&["anthropic", "openai"], &["anthropic", "openai"]);
    assert_eq!(vendor_texts(&rig).len(), 1, "the leader hears it once");
    note(&["openai"], &["openai"]);
    let told = vendor_texts(&rig);
    assert_eq!(told.len(), 2);
    assert!(
        told[1].contains("review mode in force is t3-only"),
        "{}",
        told[1]
    );
    assert!(told[1].contains("the advice now is t3-only"), "{}", told[1]);
    assert_eq!(vendors_seen(&rig), vec!["openai".to_string()]);
}

#[test]
fn onevendor_unsent_vendor_notice_is_kept_and_retried() {
    let rig = rig(None, 1);
    let (f, _, _, h, _) = &rig;
    let note_from = |from: &str, admitted: &[&str], working: &[&str]| {
        let owned = |list: &[&str]| list.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        h.note_vendors(PROJECT, from, &owned(admitted), &owned(working))
            .unwrap();
    };
    note_from(WORKER_ID, &["openai"], &["openai"]);
    assert!(vendor_texts(&rig).is_empty());
    // A transition the leader sends itself is not told, and the old
    // observation is kept for the next event.
    note_from(LEAD_ID, &["anthropic", "openai"], &["anthropic", "openai"]);
    assert!(vendor_texts(&rig).is_empty());
    assert_eq!(vendors_seen(&rig), vec!["openai".to_string()]);
    note_from(
        WORKER_ID,
        &["anthropic", "openai"],
        &["anthropic", "openai"],
    );
    assert_eq!(vendor_texts(&rig).len(), 1);
    assert_eq!(
        vendors_seen(&rig),
        vec!["anthropic".to_string(), "openai".to_string()]
    );
    // No leader yet: the falling set is kept for the leader that comes.
    f.state
        .store()
        .update("agents", "lead-1", None, &mut |row| {
            row.fields.insert("status".into(), s("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    note_from(WORKER_ID, &["openai"], &["openai"]);
    assert_eq!(vendor_texts(&rig).len(), 1);
    assert_eq!(
        vendors_seen(&rig),
        vec!["anthropic".to_string(), "openai".to_string()]
    );
    f.state
        .store()
        .update("agents", "lead-1", None, &mut |row| {
            row.fields.insert("status".into(), s("IDLE"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    note_from(WORKER_ID, &["openai"], &["openai"]);
    assert_eq!(vendor_texts(&rig).len(), 2);
    assert_eq!(vendors_seen(&rig), vec!["openai".to_string()]);
}

#[test]
fn onevendor_an_instruction_file_change_is_not_lost_with_the_mode() {
    for by_leader in [true, false] {
        for mode in ["t3-only", "off"] {
            let rig = rig(Some(mode), 1);
            if by_leader {
                leader_gives(&rig, Some("T1"));
            } else {
                dispatcher_gives(&rig, "T1");
            }
            report(&rig, "CLAUDE.md");
            let cell = format!("{mode} leader={by_leader}");
            let held = rig.0.state.store().get("tasks", &rig.1).unwrap().unwrap();
            assert!(
                held.fields.contains_key("instructionFileChanges"),
                "after the report {cell}: {:?}",
                held.fields.keys()
            );
            let (f, id, _, h, _) = &rig;
            if mode == "off" {
                assert_eq!(reviewer_of(&rig), None, "{cell}");
            } else {
                assert_eq!(reviewer_of(&rig).as_deref(), Some("r1"), "{cell}");
                h.record_review(id, "agent:r1", "r1", "PASS", None, None)
                    .unwrap();
            }
            let delivered = f
                .state
                .store()
                .list("messages", &|row| row.id.starts_with("auto-review:"))
                .unwrap();
            assert!(
                delivered.iter().any(|row| format!("{:?}", row.fields)
                    .contains("changes the instruction file CLAUDE.md")),
                "{cell} {delivered:?}"
            );
        }
    }
}

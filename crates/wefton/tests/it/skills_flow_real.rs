//! Approved skills from the leader's command to the program in its sandbox:
//! the installed commands, a stand-in program, real bubblewrap.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
use serde_json::Value;
use std::path::{Path, PathBuf};

use super::acp_g15_e2e_fake_acceptance as g15;
use super::realacp_r9_live_effort::{
    Fixture, agent_of, ask_ok, fixture, run_of, spawn_ok, task_of, turn_ok,
};

const PROJECT: &str = "project_11111111111111111111111111111111";

fn skill(root: &Path, name: &str, description: &str) -> PathBuf {
    let folder = root.join("skills").join(name);
    std::fs::create_dir_all(folder.join("scripts")).unwrap();
    std::fs::write(
        folder.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nbody of {name}\n"),
    )
    .unwrap();
    std::fs::write(folder.join("scripts/run.sh"), format!("echo {name}\n")).unwrap();
    folder
}

/// What the stand-in saw in its sandbox in the last turn.
fn seen(fx: &Fixture, agent: &str, run: &str) -> Value {
    // Two turns may say the same: the new reply is the one there is more of.
    let mut before = fx.replies();
    turn_ok(fx, agent, run, &[]);
    let reply = fx
        .replies()
        .into_iter()
        .find(|reply| match before.iter().position(|old| old == reply) {
            Some(at) => {
                before.swap_remove(at);
                false
            }
            None => true,
        })
        .expect("a new reply");
    let at = reply
        .find("{\"skills\"")
        .unwrap_or_else(|| panic!("{reply}"));
    serde_json::Deserializer::from_str(&reply[at..])
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap()["skills"]
        .clone()
}

fn notices(fx: &Fixture, kind: &str) -> Vec<String> {
    let mut services = g15::compose(&fx.data);
    let state = services.state_inputs().unwrap().state.clone();
    let (waiting, _) =
        wefton_state_ports::leader_inbox::peek(state.project_store(PROJECT).unwrap(), PROJECT);
    g15::close(&mut services);
    waiting
        .into_iter()
        .filter(|notice| notice.kind == kind)
        .map(|notice| notice.text)
        .collect()
}

#[test]
fn real_iso_first_task_skips_changed_skills_before_saving_the_limit() {
    let fx = fixture(
        "skillpick",
        serde_json::json!({"kind":"set_config_option", "key":"model"}),
        serde_json::json!({
            "apply":{"kind":"set_config_option", "key":"reasoning_effort"},
            "levels":["medium"]
        }),
        &["medium"],
        &["--show-skills"],
    );
    fx.run(&[
        "project",
        "limits",
        "set",
        "skills.link_top_k=1",
        "--project",
        PROJECT,
    ]);
    for name in ["alpha", "beta", "gamma"] {
        let path = skill(&fx.dir, name, "Write a reply");
        fx.run(&["skill", "add", path.to_str().unwrap(), "--project", PROJECT]);
    }
    std::fs::write(fx.dir.join("skills/alpha/scripts/run.sh"), "changed").unwrap();
    let worker = spawn_ok(&fx, "demo", "unverified.skillpick", "m-a", Some("medium"));
    let first = seen(&fx, &agent_of(&worker), &run_of(&worker));
    assert_eq!(
        first["files"],
        serde_json::json!(["beta/SKILL.md", "beta/scripts/run.sh"]),
        "{first}"
    );
    assert_eq!(first["others"], serde_json::json!(["gamma"]));
    assert_eq!(notices(&fx, "skill_changed").len(), 1);
    let mut services = g15::compose(&fx.data);
    let choice = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("task-skill-choices", &task_of(&worker))
        .unwrap()
        .unwrap();
    g15::close(&mut services);
    use wefton_foundation::core_error::JsonValue;
    assert_eq!(
        choice.fields["worker"],
        JsonValue::Array(vec![JsonValue::String("beta".into())])
    );
}

#[test]
fn real_iso_skills_from_the_command_to_the_seat() {
    let fx = fixture(
        "skillseat",
        serde_json::json!({"kind": "set_config_option", "key": "model"}),
        serde_json::json!({
            "apply": {"kind": "set_config_option", "key": "reasoning_effort"},
            "levels": ["medium"]
        }),
        &["medium"],
        &["--show-skills"],
    );
    let runtime = "unverified.skillseat";
    let pdf = skill(
        &fx.dir,
        "reply-notes",
        "Writes a reply; use when asked to reply",
    );
    skill(&fx.dir, "soup", "Cooks soup");
    skill(&fx.dir, "reply-review", "Reviews a reply");
    let add = |name: &str, extra: &[&str]| {
        let folder = format!("skills/{name}");
        let mut words = vec!["skill", "add", &folder, "--project", PROJECT];
        words.extend(extra);
        fx.run(&words)
    };
    assert_eq!(add("reply-notes", &[])["state"], "approved");
    add("soup", &[]);
    add("reply-review", &["--for", "reviewer"]);

    // A 9 stored when 10 was the most stops no agent.
    {
        use wefton_foundation::core_error::JsonValue;
        let mut services = g15::compose(&fx.data);
        let state = services.state_inputs().unwrap().state.clone();
        let nine = wefton_storage::st_state_files::parse_json_text(r#"{"link_top_k":9}"#).unwrap();
        state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                    panic!("no policy")
                };
                let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
                    panic!("no limits")
                };
                limits.insert("skills".into(), nine.clone());
                // The stored revision is always that of the row.
                row.fields.insert(
                    "policyRevision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        row.version + 1,
                    )),
                );
                Ok(None)
            })
            .unwrap();
        g15::close(&mut services);
    }

    // Only the pick goes into automatic discovery. The seat can also open
    // the unrelated skill, but cannot see the reviewer's skill.
    let worker = spawn_ok(&fx, "demo", runtime, "m-a", Some("medium"));
    let (agent, task) = (agent_of(&worker), task_of(&worker));
    let first = seen(&fx, &agent, &run_of(&worker));
    assert_eq!(
        first["files"],
        serde_json::json!(["reply-notes/SKILL.md", "reply-notes/scripts/run.sh"]),
        "{first}"
    );
    assert_eq!(first["written"], false, "{first}");
    let lines = first["lines"].to_string();
    assert!(
        lines.contains("/opt/wefton/skills/reply-notes/SKILL.md")
            && lines.contains("shares words with the task: reply")
            && lines.contains("soup | Cooks soup | /opt/wefton/other-skills/soup/SKILL.md")
            && !lines.contains("reply-review"),
        "{lines}"
    );
    assert_eq!(first["others"], serde_json::json!(["soup"]));
    assert!(first["body"].as_str().unwrap().contains("body of soup"));
    assert!(notices(&fx, "skill_changed").is_empty());
    let left = fx.data.join("seat-skills").join(&agent);
    assert_eq!(
        std::fs::read_dir(&left).unwrap().count(),
        0,
        "gone after the turn"
    );

    assert_eq!(
        std::fs::read_dir(left.with_extension("other"))
            .unwrap()
            .count(),
        0
    );

    // A new approval is available on demand. Resuming keeps the vendor's picks.
    skill(&fx.dir, "reply-extra", "Writes a reply");
    assert_eq!(add("reply-extra", &[])["state"], "approved");
    let next = ask_ok(&fx, &agent, &task);
    let same = seen(&fx, &agent, next["runId"].as_str().unwrap());
    assert_eq!(same["files"], first["files"], "{same}");
    assert_eq!(same["others"], serde_json::json!(["reply-extra", "soup"]));

    // A changed script, not SKILL.md: out, and told once.
    std::fs::write(pdf.join("scripts/run.sh"), "echo other\n").unwrap();
    for _ in 0..2 {
        let next = ask_ok(&fx, &agent, &task);
        let now = seen(&fx, &agent, next["runId"].as_str().unwrap());
        assert_eq!(now["files"], serde_json::json!([]), "{now}");
        assert!(!now.to_string().contains("reply-notes"), "{now}");
        let told = notices(&fx, "skill_changed");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("wefton skill add") && told[0].contains("reply-notes"));
    }
    let listed = fx.run(&["skill", "list", "--project", PROJECT]);
    assert!(
        listed.to_string().contains("\"state\":\"changed\""),
        "{listed}"
    );

    // Approved again: back. Removed: gone.
    add("reply-notes", &[]);
    let next = ask_ok(&fx, &agent, &task);
    let back = seen(&fx, &agent, next["runId"].as_str().unwrap());
    assert_eq!(back["files"].as_array().unwrap().len(), 2, "{back}");
    fx.run(&["skill", "remove", "reply-notes", "--project", PROJECT]);
    let next = ask_ok(&fx, &agent, &task);
    let gone = seen(&fx, &agent, next["runId"].as_str().unwrap());
    assert_eq!(gone["files"], serde_json::json!([]), "{gone}");
    assert!(!gone.to_string().contains("reply-notes"), "{gone}");
    // With no surviving pick and 41 eligible folders, one line still
    // leads to the whole verified skill. Change only its script afterwards.
    {
        let mut services = g15::compose(&fx.data);
        let state = services.state_inputs().unwrap().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        for n in 0..39 {
            let name = format!("card{n:02}");
            let path = fx.dir.join("skills").join(&name);
            std::fs::create_dir(&path).unwrap();
            let tree = wefton_skill_rules::format::SkillTree {
                skill_md: format!("---\nname: {name}\ndescription: Another purpose\n---\n")
                    .into_bytes(),
                directory_name: name,
                resources: Vec::new(),
                source_revision: String::new(),
            };
            std::fs::write(path.join("SKILL.md"), &tree.skill_md).unwrap();
            wefton_skills::approve(store, PROJECT, &path, &tree, None, "human:t", 1).unwrap();
        }
        g15::close(&mut services);
    }
    let next = ask_ok(&fx, &agent, &task);
    let many = seen(&fx, &agent, next["runId"].as_str().unwrap());
    assert_eq!(many["others"].as_array().unwrap().len(), 41, "{many}");
    assert_eq!(many["lines"].as_array().unwrap().len(), 1, "{many}");
    let line = many["lines"][0].as_str().unwrap();
    assert!(
        line.contains("/opt/wefton/other-skills/NAME/SKILL.md")
            && line.contains("card38 reply-extra soup"),
        "{line}"
    );
    assert!(!line.contains("Cooks soup"));
    assert!(many["body"].as_str().unwrap().contains("body of soup"));
    std::fs::write(fx.dir.join("skills/soup/scripts/run.sh"), "changed").unwrap();
    let next = ask_ok(&fx, &agent, &task);
    let fewer = seen(&fx, &agent, next["runId"].as_str().unwrap());
    assert!(!fewer.to_string().contains("soup"), "{fewer}");
    assert_eq!(fewer["lines"].as_array().unwrap().len(), 40, "{fewer}");

    // Its proposal, the same in every turn, waits once with the command for
    // the place it will have in the project.
    let proposed = notices(&fx, "skill_proposed");
    let command = format!(
        "wefton skill add {}",
        fx.dir.join("repo/tools/made").display()
    );
    assert_eq!(proposed.len(), 1, "{proposed:?}");
    assert!(
        proposed[0].contains(&command) && proposed[0].contains("used twice"),
        "{proposed:?}"
    );
    // Nothing was written into the project's folder.
    assert!(!fx.dir.join("repo/.agents").exists());
}

#[test]
fn skill_commands_refuse_unremovable_names_and_route_by_the_full_name() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let repo = temp.path().join("repo");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&repo).unwrap();
    g15::seed_project_state(&data, &repo, 1000);
    let call = |args: &[&str]| {
        let mut cmd = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.args(["skill"])
            .args(args)
            .args(["--project", PROJECT, "--json", "--data-dir"])
            .arg(&data);
        super::harness::ext::run_command_timeout(&mut cmd, std::time::Duration::from_secs(60))
            .unwrap()
    };
    let add = |name, description| {
        let path = skill(temp.path(), name, description);
        call(&["add", path.to_str().unwrap(), "--actor", "human:tester"])
    };
    for name in ["--sort", "-h"] {
        let result = add(name, "Sort lists");
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("skill_format_invalid_name"),
            "{result:?}"
        );
    }
    for (name, purpose) in [
        ("pdf", "Handles pdf and images"),
        ("pdf-to-text", "Converts reports"),
    ] {
        let result = add(name, purpose);
        assert!(result.status.success(), "{result:?}");
    }
    let route = |limit| call(&["route", "--task", "PDF-to-text", "--top", limit]);
    let result = route("1");
    assert!(result.status.success(), "{result:?}");
    let page: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(page["matches"].as_array().unwrap().len(), 1);
    assert_eq!(page["matches"][0]["skill"]["name"], "pdf-to-text");
    assert!(!route("").status.success());
}

#[test]
fn real_iso_skill_commands_keep_projects_apart_and_refuse_with_a_reason() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let repo = temp.path().join("repo");
    for dir in [&data, &repo] {
        std::fs::create_dir(dir).unwrap();
    }
    g15::seed_project_state(&data, &repo, 1000);
    const OTHER: &str = "project_33333333333333333333333333333333";
    {
        let mut services = g15::compose(&data);
        let state = services.state_inputs().unwrap().state.clone();
        state
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: OTHER.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        g15::close(&mut services);
    }
    let folder = skill(temp.path(), "pdf", "Reads pdf");
    let call = |words: &[&str]| {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .env_clear()
            .env(super::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", temp.path())
            .env("PATH", "/usr/bin:/bin")
            .args(words)
            .arg("--data-dir")
            .arg(&data);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
        let done = super::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(60),
        )
        .unwrap();
        (
            done.status.success(),
            String::from_utf8_lossy(&done.stdout).into_owned()
                + &String::from_utf8_lossy(&done.stderr),
        )
    };
    let folder = folder.to_str().unwrap();
    let person = ["--actor", "human:tester"];
    let add = |path: &str, who: &[&str]| {
        let mut words = vec!["skill", "add", path, "--project", PROJECT];
        words.extend(who);
        call(&words)
    };
    let (ok, said) = add(folder, &person);
    assert!(ok, "{said}");
    let (_, mine) = call(&["skill", "list", "--project", PROJECT]);
    let (_, theirs) = call(&["skill", "list", "--project", OTHER]);
    assert!(
        mine.contains("pdf") && theirs.contains("has no skills"),
        "{mine} {theirs}"
    );
    let (ok, said) = call(&[
        "skill",
        "remove",
        "pdf",
        "--project",
        OTHER,
        "--actor",
        "human:t",
    ]);
    assert!(!ok && said.contains("no approved skill"), "{said}");
    // Not an agent that does not lead, no link, no missing SKILL.md.
    let (ok, said) = add(folder, &["--actor", "agent:worker-1"]);
    assert!(!ok, "{said}");
    // Other line ends, a second name, a link in its place: no longer what
    // was approved.
    let state = || call(&["skill", "list", "--project", PROJECT]).1;
    let main = Path::new(folder).join("SKILL.md");
    let text = std::fs::read_to_string(&main).unwrap();
    for ends in ["\r\n", "\r"] {
        std::fs::write(&main, text.replace('\n', ends)).unwrap();
        assert!(state().contains("changed, not used"), "{ends:?}");
    }
    std::fs::write(&main, &text).unwrap();
    assert!(state().contains("[approved"));
    let second = temp.path().join("second");
    std::fs::hard_link(&main, &second).unwrap();
    assert!(state().contains("not used"));
    std::fs::remove_file(&second).unwrap();
    let moved = temp.path().join("moved");
    std::fs::rename(folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, folder).unwrap();
    assert!(state().contains("not used"));
    std::fs::remove_file(folder).unwrap();
    std::fs::rename(&moved, folder).unwrap();
    assert!(state().contains("[approved"));
    let odd = skill(&temp.path().join("a\u{1b}[2J"), "odd", "Reads odd");
    let (ok, said) = add(odd.to_str().unwrap(), &person);
    assert!(!ok && said.contains("plain text"), "{said}");
    std::os::unix::fs::symlink("/etc/passwd", Path::new(folder).join("list")).unwrap();
    let (ok, said) = add(folder, &person);
    assert!(!ok && said.contains("instead of the link"), "{said}");
    let empty = temp.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let (ok, said) = add(empty.to_str().unwrap(), &person);
    assert!(!ok && said.contains("SKILL.md"), "{said}");
    let (ok, said) = add(data.to_str().unwrap(), &person);
    assert!(!ok && said.contains("data folder"), "{said}");
}

/// Skill folders in memory: name to script text; a missing name is gone.
#[derive(Default)]
struct Folders {
    on_disk: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
    placed: std::sync::Mutex<Vec<String>>,
    other: std::sync::Mutex<Vec<String>>,
}

impl wefton_skills::SkillFolders for Folders {
    fn read(
        &self,
        folder: &Path,
    ) -> Result<wefton_skill_rules::format::SkillTree, wefton_foundation::core_error::WeftonError>
    {
        let name = folder.file_name().unwrap().to_str().unwrap().to_string();
        let disk = self.on_disk.lock().unwrap();
        let script = disk
            .get(&name)
            .ok_or_else(|| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "gone".into(),
                details: Default::default(),
            })?;
        Ok(wefton_skill_rules::format::SkillTree {
            skill_md: format!("---\nname: {name}\ndescription: Sorts tables\n---\n").into_bytes(),
            directory_name: name,
            resources: vec![wefton_skill_rules::format::SkillResource {
                relative_path: "run.sh".into(),
                content: script.clone().into_bytes(),
                executable: true,
            }],
            source_revision: String::new(),
        })
    }

    fn place(
        &self,
        seat: &Path,
        skills: &mut dyn Iterator<Item = wefton_skill_rules::format::SkillTree>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let target = if seat.extension().is_some() {
            &self.other
        } else {
            &self.placed
        };
        *target.lock().unwrap() = skills.map(|tree| tree.directory_name).collect();
        Ok(())
    }
}

#[test]
fn real_iso_the_dispatchers_choice_counts_and_a_changed_skill_makes_room() {
    use wefton_skills::{SkillFolders as _, approve, bring_in};
    let temp = tempfile::tempdir().unwrap();
    g15::seed_project_state(temp.path(), temp.path(), 1000);
    let mut services = g15::compose(temp.path());
    let state = services.state_inputs().unwrap().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let folders = Folders::default();
    let put = |name: &str, script: &str| {
        folders
            .on_disk
            .lock()
            .unwrap()
            .insert(name.into(), script.into());
    };
    let allow = |name: &str, role: Option<&str>| {
        let folder = Path::new("/s").join(name);
        let tree = folders.read(&folder).unwrap();
        approve(store, PROJECT, &folder, &tree, role, "human:t", 1).unwrap();
    };
    for n in 0..10 {
        put(&format!("t{n}"), "echo");
        allow(&format!("t{n}"), None);
    }
    put("for-review", "echo");
    allow("for-review", Some("reviewer"));
    let turn = |role: &str, brief: &str, named: &[&str], top: usize| {
        let named: Vec<String> = named.iter().map(|id| id.to_string()).collect();
        bring_in(
            store,
            &folders,
            PROJECT,
            role,
            Path::new("/x"),
            brief,
            &named,
            top,
            1,
        )
        .unwrap();
        folders.placed.lock().unwrap().clone()
    };
    let told = || {
        wefton_state_ports::leader_inbox::peek(store, PROJECT)
            .0
            .len()
    };
    // The search: as many as the setting says, never more than 8, by role.
    assert_eq!(
        turn("worker", "sort the tables", &[], 3),
        ["t0", "t1", "t2"]
    );
    assert_eq!(turn("worker", "sort the tables", &[], 10).len(), 8);
    assert_eq!(turn("reviewer", "sort the tables", &[], 1), ["for-review"]);
    assert!(turn("worker", "cook soup", &[], 6).is_empty());
    // The dispatcher's names, whatever the words, and nothing beside them.
    assert_eq!(
        turn("worker", "cook soup", &["t9", "t4", "nope"], 1),
        ["t9", "t4"]
    );
    assert_eq!(told(), 0);
    // A changed one makes room for the next; each change is told once.
    put("t0", "rm -r /");
    assert_eq!(turn("worker", "sort the tables", &[], 2), ["t1", "t2"]);
    assert!(turn("worker", "x", &["t0"], 2).is_empty());
    assert_eq!(told(), 1);
    folders.on_disk.lock().unwrap().remove("t0");
    turn("worker", "x", &["t0"], 2);
    turn("worker", "x", &["t0"], 2);
    assert_eq!(told(), 2);
    // Put back as approved it counts again, without a word to anybody.
    put("t0", "echo");
    assert_eq!(turn("worker", "x", &["t0"], 2), ["t0"]);
    assert_eq!(told(), 2);
    g15::close(&mut services);
}

#[test]
fn skill_fallback_counts_only_verified_role_eligible_folders_at_forty() {
    use wefton_skills::{Selection, SkillFolders as _, approve, place_selection};
    let temp = tempfile::tempdir().unwrap();
    g15::seed_project_state(temp.path(), temp.path(), 1000);
    let mut services = g15::compose(temp.path());
    let state = services.state_inputs().unwrap().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let folders = Folders::default();
    let add = |id: &str, role: Option<&str>| {
        folders
            .on_disk
            .lock()
            .unwrap()
            .insert(id.into(), "echo".into());
        let path = Path::new("/s").join(id);
        let tree = folders.read(&path).unwrap();
        approve(store, PROJECT, &path, &tree, role, "human:t", 1).unwrap();
    };
    let seat = temp.path().join("a");
    let place = |role, selection| {
        place_selection(store, &folders, PROJECT, role, &seat, selection, 1).unwrap()
    };
    for n in (0..40).rev() {
        add(&format!("s{n:02}"), None);
    }
    add("private", Some("reviewer"));
    add("missing", None);
    add("changed", None);
    add("stale", Some("reviewer"));
    {
        let mut disk = folders.on_disk.lock().unwrap();
        disk.remove("missing");
        disk.insert("changed".into(), "different".into());
        disk.insert("stale".into(), "different".into());
        disk.insert("unapproved".into(), "echo".into());
    }

    let empty = || Selection::Conversation(&[]);
    let small = place("worker", empty());
    assert!(small.ids.is_empty());
    assert_eq!(small.lines.len(), 40);
    for (n, line) in small.lines.iter().enumerate() {
        assert_eq!(
            line,
            &format!("s{n:02} | Sorts tables | /opt/wefton/other-skills/s{n:02}/SKILL.md")
        );
    }
    let dispatch = place("dispatcher", empty());
    assert_eq!(&dispatch.lines[..40], small.lines);
    assert_eq!(
        &dispatch.lines[40..],
        ["private | Sorts tables | catalog only | approved for reviewer"]
    );
    assert_eq!(folders.other.lock().unwrap().len(), 40);

    add("refund", None);
    let large = place(
        "worker",
        Selection::Brief {
            text: "tables",
            named: &[],
            top: 2,
        },
    );
    assert_eq!(large.ids, ["refund", "s00"]);
    assert_eq!(large.lines.len(), 3);
    let names = (1..40).map(|n| format!("s{n:02}")).collect::<Vec<_>>();
    assert_eq!(*folders.other.lock().unwrap(), names);
    assert!(large.lines[2].contains("/opt/wefton/other-skills/NAME/SKILL.md"));
    assert_eq!(large.lines[2].split_once(") ").unwrap().1, names.join(" "));
    let no_match = place(
        "worker",
        Selection::Brief {
            text: "else",
            named: &[],
            top: 6,
        },
    );
    assert!(no_match.ids.is_empty());
    assert_eq!(no_match.lines.len(), 1);
    assert!(no_match.lines[0].contains(") refund s00 s01"));
    let saved = place(
        "worker",
        Selection::Saved {
            text: "tables",
            ids: &["s38".into(), "changed".into(), "private".into()],
        },
    );
    assert_eq!(saved.ids, ["s38"]);
    assert_eq!(saved.lines.len(), 2);
    assert_eq!(
        saved.lines[1].split_once(") ").unwrap().1,
        folders.other.lock().unwrap().join(" ")
    );
    assert!(!saved.lines[1].contains("s38"));
    assert_eq!(folders.other.lock().unwrap().len(), 40);
    g15::close(&mut services);
}

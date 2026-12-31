//! A task's recorded mod reaches real turns: the worker's L1 and pointer,
//! the reviewer's first-turn L2 block, always with the core suffix, and a
//! missing stored copy refuses the turn instead of falling back silently.

use super::role_pack_host_tests::{review_rig_with_mods, run};
use super::*;

const CUSTOM_MANIFEST: &str = "format_version = 1\nid = \"custom-1\"\nmin_wefton = \"0.1.0\"\n[review]\nmode = \"standard\"\nmax_rework_rounds = 3\n";

fn write_custom_mod(tag: &str) -> wefton_testkit::TempDir {
    let temp = wefton_testkit::TempDir::new(&format!("wefton-mod-texts-{tag}"));
    for rel in wefton_mods::model::mod_files() {
        let path = temp.join(&rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = if rel == "mod.toml" {
            CUSTOM_MANIFEST.to_owned()
        } else if let Some(role) = rel
            .strip_prefix("roles/")
            .and_then(|r| r.strip_suffix(".md"))
        {
            let builtin =
                wefton_session_rules::role_prompts::prompt(role).expect("built-in role text");
            let mut lines = builtin.lines();
            let precedence = lines.next().unwrap_or_default();
            let title = lines.next().unwrap_or_default();
            format!("{precedence}\n{title}\nCUSTOM-STYLE {rel}: the house way of working\n")
        } else {
            format!("CUSTOM-STYLE {rel}: the house way of working\nsecond line\n")
        };
        std::fs::write(path, text).unwrap();
    }
    temp
}

fn install_custom(rig: &Rig) -> wefton_mods::LoadedMod {
    let tag = format!("{:?}", std::thread::current().id());
    let temp = write_custom_mod(&tag);
    let store = wefton_host_state::mod_store::FileModStore;
    let loaded = wefton_mods::load_dir(&store, &temp).unwrap();
    wefton_mods::install(
        &store,
        rig.state.data_dir.path(),
        &loaded,
        std::time::SystemTime::now(),
        std::process::id(),
    )
    .unwrap();
    // The source folder may vanish after the install; the turn reads the store.
    loaded
}

fn seed_task(rig: &Rig, id: &str, loaded: &wefton_mods::LoadedMod) {
    let text = |value: &str| JsonValue::String(value.into());
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("assignee".into(), text("a1")),
                    ("state".into(), text("ASSIGNED")),
                    ("mod".into(), loaded.selection().to_json()),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[test]
fn worker_turn_uses_recorded_mod_texts_and_core() {
    let rig = rig_with_mods();
    let loaded = install_custom(&rig);
    seed_task(&rig, "t9", &loaded);
    let result = rig.session.run_host(&step_request("human:test"));
    assert!(result.is_ok(), "{result:?}");
    let text = rig.sent_text(0);
    assert!(
        text.contains("CUSTOM-STYLE roles/worker.md"),
        "worker L1 must carry the mod style: {text}"
    );
    assert!(
        text.contains("Live host words outside fences:"),
        "worker L1 must keep the core suffix: {text}"
    );
    assert!(
        !text.contains("Finding the files and dependencies is your job"),
        "built-in worker style must be gone: {text}"
    );
    // The second turn carries the pointer, naming the task for the L2 fetch.
    rig.requeue_fixture_message();
    let mut second = step_request("human:test");
    second.run_id = Some("run2".into());
    assert!(rig.session.run_host(&second).is_ok());
    let pointer_turn = rig.sent_text(1);
    assert!(
        pointer_turn.contains("--task t9"),
        "worker pointer must name the task for its L2 fetch: {pointer_turn}"
    );
}

#[test]
fn reviewer_turn_embeds_recorded_mod_l2_and_core() {
    let rig = review_rig_with_mods();
    let loaded = install_custom(&rig);
    let selection = loaded.selection().to_json();
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields.insert("mod".into(), selection.clone());
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert!(
        text.contains("CUSTOM-STYLE roles/reviewer.md"),
        "reviewer L1 must carry the mod style"
    );
    assert!(
        text.contains("CUSTOM-STYLE details/reviewer.md"),
        "reviewer first turn must embed the mod L2"
    );
    assert!(
        text.contains("Every final report carries exactly these five fields"),
        "reviewer L2 must keep the core suffix"
    );
    assert!(
        !text.contains("The whole machine is read-only except disposable"),
        "built-in reviewer style must be gone"
    );
}

#[test]
fn dispatcher_pack_carries_recorded_mod_rules_and_core() {
    let rig = rig_with_mods();
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let loaded = install_custom(&rig);
    seed_task(&rig, "t9", &loaded);
    let mut request = step_request("human:test");
    request.write = false;
    assert!(rig.session.run_host(&request).is_ok());
    let rules = std::fs::read_to_string(
        rig.state
            .data_dir
            .path()
            .join("dispatch-packs/p1/a1")
            .join(wefton_session_rules::role_prompts::DISPATCH_RULES_FILE),
    )
    .unwrap();
    assert!(
        rules.contains("CUSTOM-STYLE details/dispatcher.md"),
        "pack rules must carry the mod L2"
    );
    assert!(
        rules.contains("A line outside a fenced block"),
        "pack rules must keep the shared core"
    );
    assert!(
        !rules.contains("Do all four, in this order"),
        "built-in dispatcher style must be gone"
    );
}

#[test]
fn missing_store_copy_refuses_the_turn() {
    let rig = rig_with_mods();
    let text = |value: &str| JsonValue::String(value.into());
    let mut selection = wefton_mods::core::builtin_selection();
    selection.id = "gone".into();
    selection.digest = "f".repeat(64);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t9".into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    ("assignee".into(), text("a1")),
                    ("state".into(), text("ASSIGNED")),
                    ("mod".into(), selection.to_json()),
                ]
                .into(),
            },
        )
        .unwrap();
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert!(
        error.message.contains("mod"),
        "the turn must refuse the missing copy loudly: {}",
        error.message
    );
}

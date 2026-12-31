//! A retired seat's copy goes by itself, its work stays: through the installed program,
//! after a run of the stand-ins.

use super::*;

fn edit(run: &Run, collection: &str, id: &str, name: &str, value: JsonValue) {
    let mut services = compose(&run.root);
    let state = &services.state_inputs().unwrap().state;
    let store = if collection == "agents" || collection == "tasks" {
        state.project_store(PROJECT).unwrap()
    } else {
        state.store()
    };
    store
        .update(collection, id, None, &mut |row| {
            row.fields.insert(name.into(), value.clone());
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
}

fn seat_id(run: &Run, name: &str) -> String {
    let wanted = format!("\"name\": String(\"{name}\")");
    run.rows("agents")
        .iter()
        .find(|row| row.contains(&wanted))
        .and_then(|row| row.split_whitespace().next())
        .unwrap_or_else(|| panic!("no seat {name}{}", run.picture()))
        .to_string()
}

fn doctor_json(run: &Run) -> Value {
    // Doctor exits nonzero when it finds anything; the JSON still prints.
    let (_ok, out) = run.command(&["doctor", "--no-canary"]);
    let line = out
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("doctor prints JSON: {out}"));
    serde_json::from_str(line).unwrap()
}

fn sweep_debug(run: &Run) -> String {
    let mut services = compose(&run.root);
    let record = services
        .state_inputs()
        .unwrap()
        .state
        .store()
        .get("copy-sweep", PROJECT)
        .unwrap();
    close(&mut services);
    format!(" sweep-record: {record:?}")
}

#[test]
fn real_iso_a_retired_seats_copy_goes_and_its_work_stays() {
    let run = rehearse(false, false);
    let seats = run.root.join("worktrees").join(PROJECT);
    let (eng, meng) = (seats.join("eng"), seats.join("meng"));
    // Work nobody committed, and a link out of the folder.
    fs::write(eng.join("textkit/left.py"), "left = 1\n").unwrap();
    fs::create_dir_all(run.sample.join("outside")).unwrap();
    fs::write(run.sample.join("outside/mine.txt"), "mine\n").unwrap();
    std::os::unix::fs::symlink(run.sample.join("outside"), eng.join("way-out")).unwrap();
    // A file git ignores that is no build output keeps a copy for a week.
    fs::create_dir_all(meng.join(".git/info")).unwrap();
    fs::write(meng.join(".git/info/exclude"), "secret.env\n").unwrap();
    fs::write(meng.join("secret.env"), "not for history\n").unwrap();
    // Settle the fixture turn's tasks: reported but never closed, they would
    // keep every copy. Settlement is another flow's work; here its outcome.
    let tasks: Vec<String> = run
        .rows("tasks")
        .iter()
        .filter_map(|row| row.split_whitespace().next().map(str::to_string))
        .collect();
    assert!(!tasks.is_empty(), "the run did tasks");
    for task in &tasks {
        edit(
            &run,
            "tasks",
            task,
            "state",
            JsonValue::String("DONE".into()),
        );
    }
    let ids = [seat_id(&run, "eng"), seat_id(&run, "meng")];
    for id in &ids {
        run.typed(&[
            "agent",
            "retire",
            id,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ]);
    }
    let pass = || {
        let (ok, out) = run.command(&[
            "maintenance",
            "--only",
            "worktrees",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ]);
        assert!(ok, "{out}{}", sweep_debug(&run));
        out
    };
    // The fixture turn leaves ignored files that are no build output; eng
    // retired long ago so they do not keep it, meng retired now so they do.
    edit(
        &run,
        "agents",
        &ids[0],
        "retiredAt",
        JsonValue::String("2020-01-01T00:00:00Z".into()),
    );
    // The first pass only records.
    let first = pass();
    assert!(eng.is_dir() && meng.is_dir(), "{first}");
    edit(
        &run,
        "projects",
        PROJECT,
        "copySweepSince",
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
    );
    let second = pass();
    assert!(
        !eng.exists(),
        "{second}{}{}",
        sweep_debug(&run),
        run.picture()
    );
    assert!(meng.join("secret.env").is_file(), "{second}");
    assert_eq!(
        fs::read_to_string(run.sample.join("outside/mine.txt")).unwrap(),
        "mine\n"
    );
    let refs = local_git(
        &run.sample,
        &["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"],
    );
    // Each tip has its own ref, ordered by tip hash: the ref that holds the
    // uncommitted work is found by looking, never by taking the first.
    let kept = refs
        .lines()
        .find(|kept| {
            local_git(&run.sample, &["ls-tree", "-r", "--name-only", kept])
                .lines()
                .any(|path| path == "textkit/left.py")
        })
        .unwrap_or_else(|| panic!("no kept ref holds the work: {second}"))
        .to_string();
    let left = local_git(&run.sample, &["show", &format!("{kept}:textkit/left.py")]);
    assert_eq!(left, "left = 1", "{refs}");
    // Doctor shows what went with its size and way back, and what stays why.
    // (Folders no seat owns stay too; they are found by their reason.)
    let doctor = doctor_json(&run);
    let copies = &doctor["copies"];
    assert!(
        copies["message"]
            .as_str()
            .unwrap()
            .contains("1 removed, 0 unsavable"),
        "{copies}"
    );
    let projects = copies["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1, "{copies}");
    let removed = projects[0]["removed"].as_array().unwrap();
    assert_eq!(removed.len(), 1, "{copies}");
    assert_eq!(
        removed[0]["path"],
        Value::String(eng.to_string_lossy().into_owned()),
        "{copies}"
    );
    assert!(
        removed[0]["bytes"].as_u64().unwrap() > 0,
        "size is shown: {copies}"
    );
    assert!(
        removed[0]["restore"][0]
            .as_str()
            .unwrap()
            .contains("wefton-restored"),
        "the way back is shown: {copies}"
    );
    let kept = projects[0]["kept"].as_array().unwrap();
    let meng_kept = kept
        .iter()
        .find(|entry| {
            entry["path"]
                .as_str()
                .unwrap()
                .ends_with("/worktrees/project_11111111111111111111111111111111/meng")
        })
        .unwrap_or_else(|| panic!("meng is kept: {copies}"));
    assert_eq!(meng_kept["reason"], "ignored-files", "{copies}");
    assert!(
        meng_kept["detail"].as_str().unwrap().contains("secret.env"),
        "names and sizes are shown: {copies}"
    );
    assert!(
        kept.iter().any(|entry| entry["reason"] == "seat-unknown"),
        "folders no seat owns are kept and shown: {copies}"
    );
    assert!(projects[0]["failed"].as_array().unwrap().is_empty());
    // The command the audit prints brings the work back.
    let audit = fs::read_to_string(run.root.join("audit.log")).unwrap();
    let start = audit
        .find("git -C '")
        .unwrap_or_else(|| panic!("no restore command"));
    let command = audit[start..].split('"').next().unwrap();
    let restored = std::process::Command::new("/bin/sh")
        .args(["-c", command])
        .status()
        .unwrap();
    assert!(restored.success(), "{command}");
    let branches = local_git(&run.sample, &["branch", "--list", "wefton-restored/*"]);
    assert!(!branches.trim().is_empty(), "{command}");
    // One command keeps a copy.
    edit(
        &run,
        "agents",
        &ids[1],
        "retiredAt",
        text("2020-01-01T00:00:00Z"),
    );
    let keep = meng.join(".wefton-keep");
    fs::write(&keep, "").unwrap();
    let kept_by_person = pass();
    assert!(meng.is_dir(), "{kept_by_person}");
    fs::rename(&keep, run.sample.join("kept-marker")).unwrap();
    // A week on, a person still has the folder open.
    let mut shell = std::process::Command::new("/bin/sleep")
        .arg("600")
        .current_dir(&meng)
        .spawn()
        .unwrap();
    let held = pass();
    let still = meng.is_dir();
    shell.kill().unwrap();
    shell.wait().unwrap();
    assert!(still, "{held}");
    let gone = pass();
    assert!(
        !meng.exists(),
        "{gone}{}{}",
        sweep_debug(&run),
        run.picture()
    );
    let end = doctor_json(&run);
    let end_copies = &end["copies"];
    assert!(
        end_copies["message"]
            .as_str()
            .unwrap()
            .contains("2 removed, 0 unsavable"),
        "{end_copies}"
    );
    let end_projects = end_copies["projects"].as_array().unwrap();
    let end_removed = end_projects[0]["removed"].as_array().unwrap();
    assert_eq!(end_removed.len(), 2, "{end_copies}");
    assert!(
        end_removed.iter().any(|entry| {
            entry["path"]
                .as_str()
                .unwrap()
                .ends_with("/worktrees/project_11111111111111111111111111111111/meng")
        }),
        "meng went: {end_copies}"
    );
    for entry in end_projects[0]["kept"].as_array().unwrap() {
        assert_eq!(
            entry["reason"], "seat-unknown",
            "only folders no seat owns stay: {end_copies}"
        );
    }
}

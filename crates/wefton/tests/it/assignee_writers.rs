//! A task gets its assignee through `set_holder` and nowhere else.

use std::path::Path;

/// Places that put the field into something other than a task record.
const NOT_A_TASK: [(&str, usize); 5] = [
    // The reply, the audit data and the re-bind's answer of a restack
    // name the assignee; the answer reuses the live request.
    ("messages/src/task_lifecycle/restack.rs", 4),
    // The pending rework notice of a returned check remembers the worker.
    ("wefton/src/app_entry/n01_check_return.rs", 1),
    // The single internal helper in state-ports/src/assignee.rs.
    ("state-ports/src/assignee.rs", 1),
    // The JSON row of the task list shows who holds a task.
    ("wefton/src/task_close.rs", 1),
    // The answer of `agent ask` names the seat that holds the task.
    ("agents/src/agent_registry/service.rs", 1),
];

fn sources(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" && name != "target" {
                sources(&path, found);
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            found.push(path);
        }
    }
}

#[test]
fn a_task_gets_its_assignee_in_one_place_only() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = Vec::new();
    sources(&crates, &mut found);
    assert!(found.len() > 100);
    let mut others = Vec::new();
    let mut assignee_rs_writes = 0usize;
    for path in found {
        let text = std::fs::read_to_string(&path).unwrap();
        // What follows the first test module is test code.
        let mut lines = text.lines().peekable();
        let mut code = String::new();
        while let Some(line) = lines.next() {
            if line == "#[cfg(test)]" && lines.peek().is_some_and(|next| next.contains("mod ")) {
                break;
            }
            code.push_str(line);
            code.push('\n');
        }
        let text = code;
        let flat: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let writes = [
            "insert(\"assignee\",",
            "\"assignee\".into(),",
            "\"assignee\".to_owned(),",
            "\"assignee\".to_string(),",
            "patch,\"assignee\",",
            "fields,\"assignee\",",
            "pair(\"assignee\"",
        ]
        .iter()
        .map(|way| flat.matches(way).count())
        .sum::<usize>();
        let name = path
            .strip_prefix(&crates)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if name == "state-ports/src/assignee.rs" {
            assignee_rs_writes = writes;
        }
        let allowed = NOT_A_TASK
            .iter()
            .find(|(file, _)| *file == name)
            .map_or(0, |(_, count)| *count);
        if writes > allowed {
            others.push(format!("{name}: {writes}"));
        }
    }
    assert_eq!(
        assignee_rs_writes, 1,
        "state-ports/src/assignee.rs must contain the single assignee write"
    );
    assert!(
        others.is_empty(),
        "give a task its assignee with set_holder: {others:?}"
    );
}

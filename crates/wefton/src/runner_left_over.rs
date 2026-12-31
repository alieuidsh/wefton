//! Ended programs that a project's runner has not cleared, for `status` and
//! `doctor`. Nothing is stored for this: the kernel lists a runner's children
//! and says which of them have ended.

use crate::app_entry::n01_status::observe_runner_daemon;
use wefton_state_ports::store::StatePorts;

/// One row for each project whose runner has any.
pub(crate) fn rows(state: &dyn StatePorts, projects: &[String]) -> Vec<serde_json::Value> {
    rows_at_minimum_age(state, projects, 60)
}

fn rows_at_minimum_age(
    state: &dyn StatePorts,
    projects: &[String],
    minimum_age_s: u64,
) -> Vec<serde_json::Value> {
    projects
        .iter()
        .filter_map(|project| {
            let store = state.project_store(project).ok()?;
            let pid = observe_runner_daemon(store, project).ok()?.child_owner?;
            let (count, oldest) =
                wefton_process::left_over::seen_from_outside(pid, minimum_age_s)?;
            Some(serde_json::json!({
                "project": project,
                "count": count,
                "oldestSeconds": oldest,
                "message": format!("{count} ended programs of the runner are not cleared yet, the oldest was started {oldest} s ago; the runner keeps trying"),
                "message_zh_tw": format!("執行器有 {count} 個已結束的程式尚未清除，最久的在 {oldest} 秒前啟動；執行器會繼續嘗試"),
            }))
        })
        .collect()
}

/// The same over every project of a data folder.
pub(crate) fn of_data_dir(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
    if !data_dir.join("wefton.db").is_file() {
        return Vec::new();
    }
    let Ok(state) = crate::web_fetch::open_state_ports(data_dir) else {
        return Vec::new();
    };
    let projects: Vec<String> = state
        .store()
        .list("projects", &|_| true)
        .map(|rows| rows.into_iter().map(|row| row.id).collect())
        .unwrap_or_default();
    rows(state.as_ref(), &projects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;

    /// A runner that holds an ended child is named with its count; another
    /// process under the recorded number is not.
    #[test]
    fn an_ended_child_is_shown_for_its_own_runner_only() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().canonicalize().unwrap();
        let state = crate::web_fetch::open_state_ports(&data_dir).unwrap();
        // The holder is a dedicated subprocess, never this test process:
        // other tests sharing this process may leave their own ended
        // children behind, which would be counted here too. The holder
        // keeps its ended child unreaped, so it stays visible.
        let holder = wefton_process::test_guard::ChildGuard::spawn(
            std::process::Command::new("python3")
                .arg("-c")
                .arg(
                    "import subprocess, time; \
                     hold = subprocess.Popen(['/bin/true']); time.sleep(300)",
                )
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null()),
        )
        .unwrap();
        let me = holder.id();
        assert!(me > 1, "only a started child is observed, never pid {me}");
        let started = wefton_process::process_identity::query_process_start_time(me).unwrap();
        let started = started.duration_since(UNIX_EPOCH).unwrap().as_millis();
        let started = u64::try_from(started).unwrap();
        let projects = ["1", "2"].map(|digit| format!("project_{}", digit.repeat(32)));
        for (project, started) in projects.iter().zip([started, started - 1]) {
            let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
            let fields = [
                ("holder_pid".to_owned(), number(u64::from(me))),
                ("holder_started_ms".to_owned(), number(started)),
            ];
            let row = InsertRecord {
                id: project.clone(),
                fields: fields.into(),
            };
            let known = InsertRecord {
                id: project.clone(),
                fields: [("name".to_owned(), JsonValue::String("p".into()))].into(),
            };
            state.store().insert("projects", &known).unwrap();
            let store = state.project_store(project).unwrap();
            store.insert("runner-control", &row).unwrap();
        }
        assert!(rows(state.as_ref(), &projects).is_empty());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let shown = rows_at_minimum_age(state.as_ref(), &projects, 0);
            if shown.len() == 1 && shown[0]["count"] == 1 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the holder's ended child never showed: {shown:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let too_young = rows_at_minimum_age(state.as_ref(), &projects, u64::MAX);
        let shown = rows_at_minimum_age(state.as_ref(), &projects, 0);
        // The guard ends the whole tree, root included, then reaps it;
        // `wait` alone would spare the still-sleeping root and hang.
        drop(holder);
        assert!(too_young.is_empty());
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0]["project"], projects[0].as_str());
        assert_eq!(shown[0]["count"], 1);
        assert!(shown[0]["oldestSeconds"].is_u64());
    }
}

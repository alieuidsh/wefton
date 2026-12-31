//! What the last launches did, kept in the data folder: the time of each step,
//! and the home paths a launch wanted to put back and had to leave out.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::redact::scrub_bytes;

const TIMES: &str = "launch-times.log";
const LEFT_OUT: &str = "home-left-out";
const MAX_TIMES_BYTES: u64 = 64 * 1024;
const MAX_LEFT_OUT: usize = 64;

/// An agent id is a file name here. Dots are allowed, as in the product's
/// own id rules; climbing out with them is not.
fn plain(agent: &str) -> bool {
    !agent.is_empty()
        && agent.len() <= 128
        && agent != "."
        && !agent.contains("..")
        && agent.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.'
        })
}

fn owner_only(options: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// One step of one launch. A record that cannot be written is only missing.
pub fn step(data_dir: &Path, agent: &str, name: &str, took: Duration) {
    if !plain(agent) || !data_dir.is_dir() {
        return;
    }
    let path = data_dir.join(TIMES);
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_TIMES_BYTES) {
        let _ = std::fs::rename(&path, data_dir.join(format!("{TIMES}.1")));
    }
    if let Ok(mut file) =
        owner_only(std::fs::OpenOptions::new().create(true).append(true)).open(path)
    {
        let line = format!("{agent} {name} {}\n", took.as_millis());
        let _ = file.write_all(&scrub_bytes(line.as_bytes()));
    }
}

/// The steps of the most recent launch: the lines of the last agent, from
/// where that launch began.
pub fn last_launch(data_dir: &Path) -> Vec<(String, u64)> {
    let text = std::fs::read_to_string(data_dir.join(TIMES)).unwrap_or_default();
    let mut steps: Vec<(String, u64)> = Vec::new();
    let mut agent = None;
    for line in text.lines().rev() {
        let mut words = line.split(' ');
        let (Some(who), Some(name), Some(ms)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        if *agent.get_or_insert(who) != who || steps.iter().any(|(seen, _)| seen == name) {
            break;
        }
        let Ok(ms) = ms.parse() else { continue };
        steps.push((name.to_owned(), ms));
    }
    steps.reverse();
    steps
}

/// Where the part of the left-out list an agent is told about lies.
pub const NOTICE: &str = "home-left-out-own";

/// Replace what the last launch of `agent` had to leave out.
pub fn set_left_out(data_dir: &Path, agent: &str, paths: &[PathBuf]) {
    write_list(data_dir, LEFT_OUT, agent, paths);
}

/// Replace what `agent` is told of `paths`: only those inside one of `own`.
pub fn set_notice(data_dir: &Path, agent: &str, paths: &[PathBuf], own: &[PathBuf]) {
    let own: Vec<PathBuf> = own
        .iter()
        .filter_map(|folder| folder.canonicalize().ok())
        .filter(|folder| folder.parent().is_some())
        .collect();
    let told: Vec<PathBuf> = paths
        .iter()
        .filter(|path| own.iter().any(|folder| path.starts_with(folder)))
        .cloned()
        .collect();
    write_list(data_dir, NOTICE, agent, &told);
}

fn write_list(data_dir: &Path, folder: &str, agent: &str, paths: &[PathBuf]) {
    if !plain(agent) || !data_dir.is_dir() {
        return;
    }
    let folder = data_dir.join(folder);
    let file = folder.join(agent);
    if paths.is_empty() {
        let _ = std::fs::remove_file(file);
        return;
    }
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
    };
    #[cfg(not(unix))]
    let created = std::fs::create_dir_all(&folder);
    if created.is_err() {
        return;
    }
    if let Ok(mut out) = owner_only(
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true),
    )
    .open(file)
    {
        // A folder's name is foreign text: it may hold a key.
        let mut list = String::new();
        for path in paths.iter().take(MAX_LEFT_OUT) {
            list.push_str(&format!("{}\n", path.display()));
        }
        let _ = out.write_all(&scrub_bytes(list.as_bytes()));
    }
}

/// Every agent's left-out paths, for `status`.
pub fn left_out_all(data_dir: &Path) -> Vec<std::collections::BTreeMap<&'static str, String>> {
    let mut rows = Vec::new();
    let Ok(entries) = std::fs::read_dir(data_dir.join(LEFT_OUT)) else {
        return rows;
    };
    for entry in entries.flatten().take(256) {
        let agent = entry.file_name().to_string_lossy().into_owned();
        for path in std::fs::read_to_string(entry.path())
            .unwrap_or_default()
            .lines()
        {
            rows.push([("agent", agent.clone()), ("path", path.to_owned())].into());
        }
    }
    rows
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_last_launch_and_what_was_left_out_read_back() {
        let dir = crate::test_scratch::Scratch::new("launch-record").unwrap();
        step(&dir, "agent_a", "view", Duration::from_millis(5));
        step(&dir, "agent_b", "view", Duration::from_millis(7));
        step(&dir, "agent_b", "outer_check", Duration::from_millis(9));
        assert_eq!(
            last_launch(&dir),
            [("view".to_owned(), 7), ("outer_check".to_owned(), 9)]
        );
        set_left_out(&dir, "agent_a", &[PathBuf::from("/h/big")]);
        assert_eq!(left_out_all(&dir).len(), 1);
        set_left_out(&dir, "agent_a", &[]);
        assert!(left_out_all(&dir).is_empty());
        set_left_out(&dir, "../x", &[PathBuf::from("/h/big")]);
        assert!(left_out_all(&dir).is_empty());
    }

    #[test]
    fn a_key_in_a_folder_name_is_not_kept() {
        let dir = crate::test_scratch::Scratch::new("launch-record-key").unwrap();
        let key = "sk-AbCdEfGh12345678";
        set_left_out(&dir, "agent_a", &[PathBuf::from(format!("/h/{key}"))]);
        let rows = left_out_all(&dir);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0]["path"].contains(key), "{rows:?}");
        set_notice(&dir, "agent_a", &[dir.join(key)], &[dir.to_path_buf()]);
        let told = std::fs::read_to_string(dir.join(NOTICE).join("agent_a")).unwrap();
        assert!(!told.contains(key), "{told}");
    }

    #[test]
    fn an_agent_is_told_only_its_own() {
        let dir = crate::test_scratch::Scratch::new("launch-record-own").unwrap();
        let mine = dir.canonicalize().unwrap().join("mine");
        std::fs::create_dir(&mine).unwrap();
        let paths = [mine.join(".npm"), PathBuf::from("/home/other/.npm")];
        set_left_out(&dir, "agent_a", &paths);
        set_notice(&dir, "agent_a", &paths, std::slice::from_ref(&mine));
        let told = std::fs::read_to_string(dir.join(NOTICE).join("agent_a")).unwrap();
        assert_eq!(told, format!("{}\n", paths[0].display()));
        assert_eq!(left_out_all(&dir).len(), 2);
    }

    #[test]
    fn dotted_agent_ids_keep_their_records_but_cannot_climb() {
        let dir = crate::test_scratch::Scratch::new("launch-record-dot").unwrap();
        step(&dir, "agent.a", "view", Duration::from_millis(5));
        assert_eq!(last_launch(&dir), [("view".to_owned(), 5)]);
        set_left_out(&dir, "agent.a", &[PathBuf::from("/h/big")]);
        assert_eq!(left_out_all(&dir).len(), 1);
        set_left_out(&dir, "agent.a", &[]);
        let dir = crate::test_scratch::Scratch::new("launch-record-dot-bad").unwrap();
        for bad in [".", "..", "a..b"] {
            set_left_out(&dir, bad, &[PathBuf::from("/h/big")]);
            step(&dir, bad, "view", Duration::from_millis(5));
        }
        assert!(left_out_all(&dir).is_empty());
        assert!(last_launch(&dir).is_empty());
    }
}

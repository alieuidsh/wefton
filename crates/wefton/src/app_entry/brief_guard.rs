//! The turn-time brief guard: brief-named files the red list or secret
//! names protect never reach role packs.
use std::path::Path;

use wefton_code_index::exclusions::{ExclusionConfig, ExclusionEngine};

/// Build the [`wefton_sessions::session_command::BriefGuard`] for this
/// host's data dir. The closure stores only the data dir and compiles
/// the exclusion engine fresh per file, so a list change holds at the
/// next pack without any cache to invalidate. Any failure withholds.
pub fn for_data_dir(
    data_dir: &std::path::Path,
) -> Option<wefton_sessions::session_command::BriefGuard> {
    use std::sync::Arc;
    let data_dir = data_dir.to_owned();
    Some(Arc::new(move |root: &Path, rel: &str| {
        // Hidden autorun files never reach a pack either, clean or
        // not: the brief names them, the pack must not read them.
        let hidden = wefton_contracts::project_autorun::hidden_file(rel, &mut |_| false).is_some();
        if hidden {
            return true;
        }
        let engine = match ExclusionEngine::compile(&ExclusionConfig {
            data_dir: Some(data_dir.clone()),
            ..Default::default()
        }) {
            Ok(engine) => engine,
            Err(_) => return true,
        };
        wefton_review::review_assign::changed_files::is_protected(&engine, root, rel).is_some()
    }))
}

#[cfg(all(test, target_os = "linux"))]
mod brief_guard_tests {
    use super::*;

    /// The pack guard withholds red-listed and secret-named
    /// files, keeps public ones, and withholds when the list is broken.
    #[test]
    fn guard_withholds_protected_files() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let data = root.path().join("data");
        std::fs::create_dir(&work).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::fs::write(
            data.join("red-list.txt"),
            format!("customer-data.csv\n{}\n", work.join("abs-red.md").display()),
        )
        .unwrap();
        let guard = for_data_dir(&data).expect("a guard on linux");
        assert!(guard(&work, "customer-data.csv"));
        assert!(guard(&work, "abs-red.md"));
        assert!(guard(&work, "my-credentials.md"));
        assert!(!guard(&work, "note.md"));
        std::fs::write(data.join("red-list.txt"), "[\n").unwrap();
        assert!(guard(&work, "note.md"), "a broken list withholds all");
    }

    /// Hidden autorun files never reach a pack.
    #[test]
    fn guard_withholds_hidden_autorun_files() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let data = root.path().join("data");
        std::fs::create_dir(&work).unwrap();
        std::fs::create_dir(&data).unwrap();
        let guard = for_data_dir(&data).expect("a guard on linux");
        assert!(guard(&work, ".claude/hooks/hook.py"));
        assert!(guard(&work, ".claude/settings.json"));
        assert!(!guard(&work, "note.md"));
    }
}

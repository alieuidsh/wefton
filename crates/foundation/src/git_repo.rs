//! Whose repository a git call runs for, named by every caller that starts git.
//!
//! There is no default and no `None`: each of the four ways a repository reaches wefton
//! has its own constructor, and the constructor's inputs are the only provenance the
//! value carries. The host side takes the project's known git folder from the value
//! itself (a seat's worktree verifies against it); a folder wefton itself just made, or
//! a repository-free command, carries no known folder. The worktree's own `.git` is
//! never followed to find a repository: it is only compared against the carried folder.
//!
//! * (a) [`GitRepo::project_record`]: the project's verified git folder, from the
//!   project record's field alone (written by the person's own `wefton project open`).
//! * (b) [`GitRepo::seat_record`]: a seat or a copy of a project, from that seat's record
//!   plus the project record's verified git folder.
//! * (c) [`GitRepo::person_argument`]: a folder the person names while opening a project
//!   (the start folder or `--repo`), before any record exists.
//! * (d) [`GitRepo::wefton_made`]: a folder wefton itself has just made and nobody else
//!   writes, or a repository-free command; the call's own folder names the folder.
//!
//! Nothing a worker writes ever produces one of these values: the constructors of (a) to
//! (c) take paths from records or from the person's own argument only, and (d) takes no
//! input at all. The provenance test walks every construction site in the workspace and
//! fails on any site it does not recognize.
//! 每次啟動 git 都要指名是誰的儲存庫，沒有預設也沒有空值。

use std::path::{Path, PathBuf};

/// Which of the four roads a [`GitRepo`] came by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitRepoCase {
    /// (a) The project's own repository, from the project record.
    Project,
    /// (b) A seat or a copy of a project, from the seat's record plus the project record.
    Seat,
    /// (c) A folder the person names while opening a project, before any record exists.
    PersonPath,
    /// (d) A folder wefton itself has just made, or a repository-free command.
    Fresh,
}

/// The project row field that names the verified git folder.
pub const VERIFIED_GIT_FOLDER_FIELD: &str = "gitCommonDir";

/// The verified repository folder of a project, exactly as the person's own
/// `wefton project open` stored it in the project row: the canonical common folder
/// with its device and inode. For an ordinary repository it is `<repo>/.git`; for a
/// linked worktree it is the folder the pointer named, after both directions were
/// proved and the folder passed the red list, the sign-in-folder rule and the
/// approved roots. The host side takes the known git folder from this value alone
/// and only compares the worktree's own `.git` against it, never follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedGitFolder {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl VerifiedGitFolder {
    /// The stored folder: a canonical common folder with its device and inode.
    /// Pure: the inputs come from the project row, never from a worktree.
    pub fn new(path: PathBuf, dev: u64, ino: u64) -> Self {
        VerifiedGitFolder { path, dev, ino }
    }

    /// The canonical common folder.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The device the folder stood on when it was verified.
    pub fn dev(&self) -> u64 {
        self.dev
    }

    /// The inode the folder had when it was verified.
    pub fn ino(&self) -> u64 {
        self.ino
    }

    /// The row value back: `{"path": ..., "dev": ..., "ino": ...}`.
    pub fn json(&self) -> crate::core_error::JsonValue {
        use crate::core_error::{JsonNumber, JsonValue};
        JsonValue::Object(
            [
                (
                    "path".to_string(),
                    JsonValue::String(self.path.to_string_lossy().into_owned()),
                ),
                (
                    "dev".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(self.dev)),
                ),
                (
                    "ino".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(self.ino)),
                ),
            ]
            .into(),
        )
    }

    /// The stored folder from the project row's field value, if it parses: an
    /// absolute canonical path with a device and an inode. Anything else is not a
    /// stored folder. Pure: no filesystem reads.
    pub fn from_json(value: &crate::core_error::JsonValue) -> Option<Self> {
        use crate::core_error::JsonValue;
        let JsonValue::Object(fields) = value else {
            return None;
        };
        let path = match fields.get("path") {
            Some(JsonValue::String(path)) if Path::new(path).is_absolute() => PathBuf::from(path),
            _ => return None,
        };
        let number = |key: &str| match fields.get(key) {
            Some(JsonValue::Number(number)) => number.as_u64(),
            _ => None,
        };
        Some(VerifiedGitFolder {
            path,
            dev: number("dev")?,
            ino: number("ino")?,
        })
    }

    /// The stored folder from the project row's fields, if the row has one.
    pub fn from_row(
        fields: &std::collections::BTreeMap<String, crate::core_error::JsonValue>,
    ) -> Option<Self> {
        fields
            .get(VERIFIED_GIT_FOLDER_FIELD)
            .and_then(Self::from_json)
    }

    /// The identity of `folder`: the device and inode on Unix, the volume serial
    /// number and file index on Windows. `None` when the folder cannot be
    /// stated. The stable library names no Windows file index, so Windows
    /// reads it through the same safe helper the filesystem boundary uses.
    pub fn file_id(folder: &Path) -> Option<(u64, u64)> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(folder).ok()?;
            Some((meta.dev(), meta.ino()))
        }
        #[cfg(not(unix))]
        {
            let file = std::fs::File::open(folder).ok()?;
            let info = winapi_util::file::information(&file).ok()?;
            Some((info.volume_serial_number(), info.file_index()))
        }
    }

    /// The common folder of a project row of an older version, which names no
    /// verified folder: when `<repo>/.git` is a real folder it is that folder, by
    /// canonical path with its device and inode. A file, a link, or anything else
    /// is not answered here: those calls refuse until the person opens the project
    /// once. The folder itself is never opened or read, only stated.
    pub fn legacy_dir(repo: &Path) -> Option<Self> {
        let dotgit = repo.join(".git");
        if !dotgit.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            return None;
        }
        let path = std::fs::canonicalize(&dotgit).ok()?;
        let (dev, ino) = Self::file_id(&path)?;
        Some(VerifiedGitFolder { path, dev, ino })
    }
}

/// Whose repository a git call runs for. See the module note for the four roads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepo {
    case: GitRepoCase,
    /// The verified git folder the known folder is taken from (cases (a) and (b)).
    verified: Option<VerifiedGitFolder>,
    /// The person's own path, resolved while opening (case (c) only).
    person: Option<PathBuf>,
    /// The seat or copy the call runs in (case (b) only).
    seat: Option<PathBuf>,
    reopen_command: Option<String>,
}

impl GitRepo {
    /// (a) The project's verified git folder, from that project row field alone.
    pub fn project_record(verified: &VerifiedGitFolder) -> Self {
        GitRepo {
            case: GitRepoCase::Project,
            verified: Some(verified.clone()),
            person: None,
            seat: None,
            reopen_command: None,
        }
    }

    /// (b) A seat or a copy of a project: the seat's folder from its record plus the
    /// project record's verified git folder, which the seat verifies against.
    pub fn seat_record(seat: &Path, verified: &VerifiedGitFolder) -> Self {
        GitRepo {
            case: GitRepoCase::Seat,
            verified: Some(verified.clone()),
            person: None,
            seat: Some(seat.to_path_buf()),
            reopen_command: None,
        }
    }

    /// (a) from the project row's field, or from the row's repository path when the
    /// row is of an older version: a real `<repo>/.git` folder counts as the field
    /// until the host writes the row. Anything else refuses at use with the sentence
    /// that names `wefton project open` as the repair: never silently followed.
    pub fn project_record_or_legacy(verified: Option<VerifiedGitFolder>, repo: &Path) -> Self {
        match verified.or_else(|| VerifiedGitFolder::legacy_dir(repo)) {
            Some(verified) => Self::project_record(&verified),
            None => Self::project_unverified(),
        }
    }

    /// (b) from the project row's field, or from the row's repository path when the
    /// row is of an older version: a real `<repo>/.git` folder counts as the field
    /// until the host writes the row. Anything else is a row the person must open
    /// once: the host side refuses with the sentence that names `wefton project
    /// open` as the repair, never silently following the pointer.
    pub fn seat_record_or_legacy(
        seat: &Path,
        verified: Option<VerifiedGitFolder>,
        repo: &Path,
    ) -> Self {
        match verified.or_else(|| VerifiedGitFolder::legacy_dir(repo)) {
            Some(verified) => Self::seat_record(seat, &verified),
            // No repository named at all: the old no-record road, plain git in
            // the seat's own folder. A named but unverifiable repository is a
            // row the person must open once (see above).
            None if repo.as_os_str().is_empty() => Self::wefton_made(),
            None => Self::project_unverified(),
        }
    }

    /// (a) for a project row that names no verified folder and whose repository is
    /// not a plain folder: the host side refuses with the sentence that names
    /// `wefton project open` as the repair. Only the legacy road above builds one.
    fn project_unverified() -> Self {
        GitRepo {
            case: GitRepoCase::Project,
            verified: None,
            person: None,
            seat: None,
            reopen_command: None,
        }
    }

    /// (c) A folder the person names while opening a project (the start folder or
    /// `--repo`), before any record exists: the person's own act, on the host.
    pub fn person_argument(path: &Path) -> Self {
        GitRepo {
            case: GitRepoCase::PersonPath,
            verified: None,
            person: Some(path.to_path_buf()),
            seat: None,
            reopen_command: None,
        }
    }

    /// (d) A folder wefton itself has just made and nobody else writes, or a
    /// repository-free command such as a global setting read: no known folder is
    /// needed, and no input is taken, so no caller can smuggle one in.
    pub fn wefton_made() -> Self {
        GitRepo {
            case: GitRepoCase::Fresh,
            verified: None,
            person: None,
            seat: None,
            reopen_command: None,
        }
    }

    /// (a) when the project row names a verified folder, else (d): a row that names
    /// no repository keeps the old no-record road, plain git in the call's own folder.
    pub fn project_or_made(verified: Option<&VerifiedGitFolder>) -> Self {
        match verified {
            Some(verified) => Self::project_record(verified),
            None => Self::wefton_made(),
        }
    }

    /// (b) when the project row names a verified folder, else (d): a row that names
    /// no repository keeps the old no-record road, plain git in the seat's own folder.
    pub fn seat_or_made(seat: &Path, verified: Option<&VerifiedGitFolder>) -> Self {
        match verified {
            Some(verified) => Self::seat_record(seat, verified),
            None => Self::wefton_made(),
        }
    }

    /// A complete repair command supplied by the project-aware caller.
    pub fn with_reopen_command(mut self, command: String) -> Self {
        self.reopen_command = Some(command);
        self
    }

    /// The project-aware caller's repair command, if available.
    pub fn reopen_command(&self) -> Option<&str> {
        self.reopen_command.as_deref()
    }

    /// Which of the four roads this value came by.
    pub fn case(&self) -> GitRepoCase {
        self.case
    }

    /// The verified git folder for (a) and (b), if the row named one.
    pub fn verified(&self) -> Option<&VerifiedGitFolder> {
        self.verified.as_ref()
    }

    /// The path the host side takes the known git folder from: the verified folder
    /// for (a) and (b), the person's path for (c), none for (d).
    pub fn known_source(&self) -> Option<&Path> {
        self.verified
            .as_ref()
            .map(VerifiedGitFolder::path)
            .or(self.person.as_deref())
    }

    /// The seat or copy the call runs in (case (b) only).
    pub fn seat(&self) -> Option<&Path> {
        self.seat.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R8 provenance: the constructors never touch the filesystem, so no worktree content
    /// can influence the value: missing folders construct as well as real ones.
    #[test]
    fn constructors_read_nothing() {
        let missing = Path::new("/nonexistent-wefton-r8-provenance/repo");
        let stored = VerifiedGitFolder::new(missing.join(".git"), 7, 9);
        let project = GitRepo::project_record(&stored);
        assert_eq!(project.case(), GitRepoCase::Project);
        assert_eq!(project.known_source(), Some(missing.join(".git").as_path()));
        assert_eq!(project.seat(), None);
        let seat = GitRepo::seat_record(missing, &stored);
        assert_eq!(seat.case(), GitRepoCase::Seat);
        assert_eq!(seat.known_source(), Some(missing.join(".git").as_path()));
        assert_eq!(seat.seat(), Some(missing));
        let person = GitRepo::person_argument(missing);
        assert_eq!(person.case(), GitRepoCase::PersonPath);
        assert_eq!(person.known_source(), Some(missing));
        let fresh = GitRepo::wefton_made();
        assert_eq!(fresh.case(), GitRepoCase::Fresh);
        assert_eq!(fresh.known_source(), None);
    }

    /// R9 rows: the field value round-trips, and anything else parses as no folder.
    #[test]
    fn constructors_ignore_a_malformed_stored_folder() {
        use crate::core_error::{JsonNumber, JsonValue};
        let stored = VerifiedGitFolder::new(PathBuf::from("/repo/.git"), 7, 9);
        let back = VerifiedGitFolder::from_json(&stored.json()).unwrap();
        assert_eq!(back, stored);
        assert_eq!(back.path(), Path::new("/repo/.git"));
        assert_eq!((back.dev(), back.ino()), (7, 9));
        for value in [
            JsonValue::Null,
            JsonValue::String("/repo/.git".into()),
            JsonValue::Object(
                [
                    (
                        "path".to_string(),
                        JsonValue::String("relative/.git".into()),
                    ),
                    (
                        "dev".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(7)),
                    ),
                    (
                        "ino".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(9)),
                    ),
                ]
                .into(),
            ),
            JsonValue::Object(
                [("path".to_string(), JsonValue::String("/repo/.git".into()))].into(),
            ),
        ] {
            assert_eq!(VerifiedGitFolder::from_json(&value), None);
        }
    }

    fn enclosing_fn(lines: &[&str], at: usize) -> String {
        for line in lines[..at].iter().rev() {
            let code = line.split('"').next().unwrap_or("");
            let words: Vec<&str> = code.split_whitespace().collect();
            if let Some(pos) = words.iter().position(|word| *word == "fn")
                && let Some(name) = words.get(pos + 1)
            {
                let name: String = name
                    .chars()
                    .take_while(|c| *c != '(' && *c != '<')
                    .collect();
                if !name.is_empty() {
                    return name;
                }
            }
        }
        "<unknown>".to_string()
    }

    fn walk(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "target" || name == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }

    /// R8 provenance: every construction site of (a) to (c) in the workspace is a reviewed
    /// one: the value's path comes from a record or from the person's own argument, never
    /// from a worktree's content. A new site fails here until it is reviewed and listed.
    /// (`wefton_made` takes no input, so no content can reach it.)
    #[test]
    fn construction_sites_are_reviewed() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        let root = root.canonicalize().expect("workspace root");
        let mut files = Vec::new();
        walk(&root.join("crates"), &mut files);
        let mut sites = std::collections::BTreeSet::new();
        for file in &files {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            for (at, line) in lines.iter().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                if line.contains("GitRepo::project_record")
                    || line.contains("GitRepo::seat_record")
                    || line.contains("GitRepo::person_argument")
                {
                    let rel = file.strip_prefix(&root).unwrap_or(file);
                    let site = format!(
                        "{}:{}",
                        rel.to_string_lossy().replace('\\', "/"),
                        enclosing_fn(&lines, at)
                    );
                    sites.insert(site);
                }
            }
        }
        let recognized: std::collections::BTreeSet<String> = RECOGNIZED_SITES
            .iter()
            .map(|site| site.to_string())
            .collect();
        let unknown: Vec<&String> = sites.difference(&recognized).collect();
        assert!(
            unknown.is_empty(),
            "unreviewed GitRepo construction sites (a path from worktree content must never reach one): {unknown:?}"
        );
        let stale: Vec<&String> = recognized.difference(&sites).collect();
        assert!(
            stale.is_empty(),
            "stale allowlist entries (remove them): {stale:?}"
        );
    }

    /// Every reviewed construction site, as `path/to/file.rs:function`.
    const RECOGNIZED_SITES: &[&str] = &[
        // Cleanup writes kept refs in the project recorded on the leftover,
        // both for the snapshot and its rollback. The worktree is pinned.
        "crates/maintenance/src/ops_cleanup_remove.rs:delete_item",
        "crates/maintenance/src/ops_cleanup_remove.rs:keep_dirty_snapshot_staged",
        // HOSTGITB unit and integration fixtures supply their own temporary
        // repository arguments and the linked seat's verified common directory.
        "crates/process/src/host_git.rs:known_common_masks_missing_instruction_entries",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_large_lfs_and_rrcache_ok",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_plain_drivers_run_inside_wall1",
        "crates/process/tests/it/hostgitb_r5.rs:hostgitb_r5_no_drivers_overhead_under_5ms",
        "crates/process/tests/it/hostgitb_r5.rs:run_env",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_configured_but_unused_passes",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_discovery_limit_refuses_by_name",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_hostile_filter_shapes_refused_before_start",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_lfs_and_crypt_exact_forms_pass_wall0",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_lfs_filter_process_passes_wall0",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_merge_driver_and_textconv_refused",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_no_drivers_no_added_step",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_person_config_during_run_kept",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_submodule_update_procedure_refused_before_start",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_unknown_entry_left_alone_no_refusal",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_way1_rebase_exec_closed",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_way2_nested_repo_closed",
        "crates/process/tests/it/hostgitb_r4.rs:hostgitb_r4_way3_submodule_git_closed",
        "crates/process/tests/it/hostgitb_r4.rs:run",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_config_append_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_config_worktree_creation_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_escape_probe_hook_plant_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_hooks_plant_blocked_when_missing",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_hooks_plant_blocked_when_present",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_info_creation_blocked_when_missing",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_info_write_blocked_when_present",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_r3_hookspath_and_include_path_into_worktree_protected",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_r3_way1_rename_dotgit_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_r3_way2_commondir_create_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_r3_way3_linked_worktree_commondir_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_r3_way4_seat_worktree_commondir_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_r3_way5_submodule_hook_and_config_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:hostgitb_worktree_common_config_worktree_blocked",
        "crates/process/tests/it/hostgitb_ways.rs:run_env",
        // The watchdog takes the worktree from the seat record, resolves it,
        // matches the recorded replay cwd and uses the verified project folder.
        "crates/agents/src/runner_svc/watchdog/prelaunch_replay.rs:continue_once",
        "crates/code-index/tests/it/linked_worktree.rs:build_and_find_on_a_linked_worktree_project",
        "crates/foundation/src/git_repo.rs:construction_sites_are_reviewed",
        "crates/foundation/src/git_repo.rs:constructors_read_nothing",
        "crates/maintenance/src/ops_cleanup.rs:remove_git_worktree_at",
        "crates/maintenance/src/ops_cleanup.rs:whose_for_leftover",
        "crates/maintenance/src/ops_host_worktrees.rs:copy",
        // The path comes from the project's record, is absolute and pinned
        // by checked_path, not from the content of a worktree.
        "crates/maintenance/src/ops_integration_branches.rs:run_for_project",
        // Repair retention gets the project folder and verified identity from
        // the project record before asking the host to use it.
        "crates/review/src/review_assign/repair_apply.rs:commit_repair",
        "crates/messages/src/task_lifecycle.rs:dependency_decision",
        "crates/messages/src/task_lifecycle.rs:dependency_main",
        "crates/messages/src/task_lifecycle.rs:start_dependent",
        "crates/messages/src/task_lifecycle/brief_scope.rs:compute",
        "crates/messages/src/task_lifecycle/flow/report.rs:assignee_tip_from",
        "crates/messages/src/task_lifecycle/flow/report.rs:seat_commit_state",
        "crates/messages/src/task_lifecycle/report_guard/linux.rs:clean_tip_counted",
        "crates/messages/src/task_lifecycle/report_guard/hidden.rs:require_untouched",
        "crates/messages/src/wait_events/mod.rs:project_main",
        "crates/messages/src/task_lifecycle/restack.rs:build_join_report",
        "crates/messages/src/task_lifecycle/restack.rs:build_linear_scope",
        "crates/messages/src/task_lifecycle/restack.rs:check_report_parents",
        "crates/messages/src/task_lifecycle/restack.rs:project_main_repo",
        "crates/messages/src/task_lifecycle/restack.rs:work_still_on_current_main",
        "crates/process/src/host_git.rs:git_repo_legacy_row_plain_folder_goes_on",
        "crates/process/src/host_git.rs:git_repo_project_bare_exchange_refuses_before_git_starts",
        "crates/process/src/host_git.rs:git_repo_project_folder_exchange_refuses_before_git_starts",
        "crates/process/src/host_git.rs:git_repo_project_missing_dotgit_refuses_before_git_starts",
        "crates/process/src/host_git.rs:git_repo_project_pointer_mismatch_names_complete_repair",
        "crates/process/src/host_git.rs:git_repo_seat_own_clone_folder_is_not_compared",
        "crates/process/src/host_git.rs:seat_claiming_another_seat_is_refused",
        "crates/process/src/host_git.rs:seat_commondir_elsewhere_is_refused",
        "crates/process/src/host_git.rs:seat_dotgit_symlink_is_refused",
        "crates/process/src/host_git.rs:seat_gitdir_at_a_red_folder_is_refused",
        "crates/process/src/host_git.rs:seat_gitdir_at_a_regular_file_is_refused",
        "crates/process/src/host_git.rs:seat_gitdir_outside_the_home_is_refused",
        "crates/process/src/host_git.rs:seat_relative_back_link_resolves_against_the_admin_folder",
        "crates/process/src/host_git.rs:seat_worktree_confines_with_the_known_git_folder",
        "crates/process/src/host_git.rs:within",
        "crates/process/src/worktree_git.rs:a_linked_worktree_and_a_forged_tree_both_commit_as_the_project_says",
        "crates/process/src/worktree_git.rs:constructors_ignore_hostile_worktree_content",
        "crates/process/src/worktree_git.rs:linked_project_identity_is_read_through_the_record_value",
        "crates/process/src/worktree_git.rs:persons_own_settings_are_read_without_a_repository",
        "crates/process/src/worktree_git.rs:seat_worktree_runs_git_with_the_known_folder",
        "crates/process/src/worktree_git.rs:source_validation_rejects_changed_head_and_redirected_git_environment",
        "crates/process/tests/it/gitbytes_acceptance.rs:private_copy_from_a_linked_worktree_source",
        "crates/process/tests/it/gitbytes_acceptance.rs:private_copy_round_trip_binds_to_the_recorded_identity",
        "crates/process/tests/it/u_c5_process_a_worktree_git.rs:p_git_changed_files_lists_tracked_and_untracked_sorted",
        "crates/process/tests/it/u_c5_process_a_worktree_git_hooks.rs:child_env",
        "crates/projects/src/worker_git_copy.rs:prepare",
        "crates/projects/src/worker_git_copy_sweep.rs:sweep_one",
        "crates/projects/src/worktree_alloc.rs:ensure_verified_writer_worktree",
        "crates/projects/src/worktree_alloc.rs:ensure_worktree",
        "crates/projects/src/worktree_alloc/git_copy.rs:prepare_windows",
        "crates/projects/src/worktree_alloc/ownership.rs:undo_allocation",
        "crates/review/src/review_assign.rs:seat_repo_for",
        "crates/review/src/review_copy.rs:seat_repo",
        "crates/review/src/review_verify_cli/verify_impl.rs:seat_repo_for_verify",
        "crates/review/src/verify_precheck.rs:seat_repo_for",
        "crates/sessions/src/session_command.rs:seat_repo_for",
        "crates/sessions/src/session_command/fresh_worktree.rs:make_git",
        "crates/sessions/src/session_command/retry_break_tests.rs:break_linked_seat_value_runs_session_git_commands",
        "crates/sessions/src/session_command/role_pack.rs:pack_index_notice",
        "crates/wefton/src/agent_facade.rs:run_find",
        // The canonical repository named by the person opening the project.
        "crates/wefton/src/app_entry/check_detect.rs:commit_markers",
        "crates/wefton/src/app_entry/n01_process.rs:bind_with_resource",
        "crates/wefton/src/app_entry/n01_process_tests.rs:the_factory_hands_git_identity_to_the_launch_owner",
        "crates/wefton/src/app_entry/n01_project.rs:derive_worker_source",
        "crates/wefton/src/app_entry/n01_project.rs:finish_with",
        "crates/wefton/src/app_entry/n01_project.rs:prepare",
        "crates/wefton/src/app_entry/n01_project.rs:windows_prepare",
        "crates/wefton/src/app_entry/n01_project_defaults.rs:repo",
        "crates/wefton/src/app_entry/n01_project_e2e.rs:git_person",
        "crates/wefton/src/app_entry/n01_project_tests.rs:owned_worktree_is_at_recorded_commit_and_rejects_mismatch",
        "crates/wefton/src/app_entry/n01_sessions.rs:construct",
        "crates/wefton/src/app_entry/n01_status.rs:code_index_status",
        "crates/wefton/src/app_entry/seat_refresh.rs:fetch_earlier",
        "crates/wefton/src/app_entry/seat_refresh.rs:stand_inner",
        "crates/wefton/src/app_entry/setup_sandbox_init.rs:write_evidence",
        "crates/wefton/src/app_entry/tool_servers.rs:prepare_export",
        "crates/wefton/src/code_index_command.rs:execute_find_cli",
        "crates/wefton/src/code_index_command.rs:execute_index_cli",
        "crates/wefton/src/code_index_triggers.rs:resolve_integration_rev",
        "crates/wefton/src/code_index_triggers.rs:trigger_base_build_with_result",
        "crates/wefton/src/code_index_triggers.rs:trigger_space_overlay_with",
        "crates/wefton/src/n01_review_refs.rs:whose",
        "crates/wefton/src/project_main.rs:detect_at_open",
        "crates/wefton/src/project_main.rs:refuse_main_branch_change",
        // The seat row supplies the worktree and the registered project supplies its Git identity.
        "crates/wefton/src/project_main.rs:request_folder_mark",
        "crates/wefton/src/project_main.rs:resolve_for_project",
        "crates/wefton/src/project_main.rs:resolve_in_repo_with_repair",
        "crates/wefton/src/project_main.rs:verify_branch_in_repo",
        "crates/wefton/src/project_checks_command.rs:export_main",
        "crates/wefton/src/project_checks_command.rs:export_main_on_a_linked_worktree_project",
        "crates/wefton/src/project_checks_command.rs:trial",
        "crates/wefton/src/task_settlement.rs:git_text",
        // The hand-over carry takes the seat folder from the agent row
        // and the verified folder from the project row: both records,
        // never worktree content.
        "crates/wefton/src/task_handover_carry.rs:whose",
        "crates/wefton/tests/it/n01_project_open_cli.rs:real_iso_missing_git_folder_repair_command_runs_as_printed",
        "crates/wefton/tests/it/n01_project_open_cli.rs:real_iso_seat_mismatch_repair_command_runs_as_printed",
        "crates/wefton/tests/it/writer_worktree_real.rs:git_known",
    ];
}

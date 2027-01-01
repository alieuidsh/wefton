//! A long prompt is never cut. Where the agent has a folder of its own that
//! its launch shows to it (a linked worktree, a review copy, a dispatch pack,
//! or its own mounted state directory on Linux), the whole text goes into a
//! file there and the prompt names the path that works inside that seat;
//! if the material cannot be made readable, the turn is refused before send.
use super::SessionCoordinator;
use super::research_report::{boundary, ensure_dir};
use crate::turn_admission::TurnAdmissionKey;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_contracts::turn_contract::TurnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::role_context::{self, IndexItem, PackInput, RenderedPack};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, FilesystemPort};
use wefton_state_ports::store::{InsertRecord, StorePort};

const HEAD_CHARS: usize = 2000;
const FOLDER: &str = ".wefton-inbox";
const IGNORE: &str = ".gitignore";
const IGNORE_ALL: &[u8] = b"*\n";
/// Files one agent keeps for the task it works on; older ones are removed.
const KEPT_FILES: usize = 8;
const MAX_TURN_FILES: usize = 128;
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// The list of the files written for each agent: clean-up removes nothing else.
const WRITTEN: &str = "prompt-files";

fn file_mode() -> u32 {
    if cfg!(windows) { 0o644 } else { 0o600 }
}

fn safe(part: &str) -> String {
    part.chars()
        .take(80)
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') => c,
            _ => '-',
        })
        .collect()
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Lines that start like a list item: what a reader would count as findings.
fn listed(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            let line = line.trim_start();
            let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
            line.starts_with("- ")
                || line.starts_with("* ")
                || (number.len() < line.len() && number.starts_with(['.', ')']))
        })
        .count()
}

/// A folder that belongs to this agent alone, and that its launch shows to it:
/// one the product keeps in its data folder (a review copy, a dispatch pack), or
/// a linked work tree. A project folder, a shared folder or somebody's own
/// repository gets no file of ours.
fn private(fs: &dyn FilesystemPort, cwd: &Path, data_dir: &Path, repo: Option<&Path>) -> bool {
    let real = |path: &Path| fs.real_path(path).ok();
    let Some(folder) = real(cwd) else {
        return false;
    };
    if repo.and_then(real).is_some_and(|repo| repo == folder) {
        return false;
    }
    let kept = real(data_dir).is_some_and(|data| folder != data && folder.starts_with(data));
    kept || boundary(fs, cwd).is_ok_and(
        |root| matches!(root.stat(Path::new(".git")), Ok(Some(git)) if git.kind == EntryKind::File),
    )
}

#[cfg(target_os = "linux")]
fn state_inbox_target(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    agent: &str,
    runtime_id: &str,
) -> Option<Target> {
    if agent.is_empty()
        || agent.len() > 128
        || !agent
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    let (leaf, guest_dir) = match runtime_id {
        "openai.codex" => ("codex", "/var/lib/wefton-state"),
        "pi.pi" => ("pi", "/var/lib/wefton-state"),
        "meta.muse" => ("muse", "/home/agent"),
        "google.agy"
            if !wefton_contracts::acp_manifest_facts::uses_generic_acp_on("linux", runtime_id) =>
        {
            (runtime_id.strip_prefix("google.")?, "/home/agent")
        }
        "xai.grok" => ("grok", "/var/lib/wefton-state"),
        "github.copilot" => ("copilot", "/var/lib/wefton-state"),
        id if id.starts_with("unverified.") => ("community", "/var/lib/wefton-state"),
        _ => return None,
    };
    let host_dir = data_dir.join("agent-state").join(agent).join(leaf);
    fs.readable_dir(&host_dir)
        .unwrap_or(false)
        .then_some(Target {
            host_dir,
            guest_prefix: Some(guest_dir.to_string()),
        })
}

#[cfg(not(target_os = "linux"))]
fn state_inbox_target(
    _fs: &dyn FilesystemPort,
    _data_dir: &Path,
    _agent: &str,
    _runtime_id: &str,
) -> Option<Target> {
    None
}

struct Target {
    host_dir: PathBuf,
    guest_prefix: Option<String>,
}

/// Where the files of one turn go.
struct Inbox<'a> {
    fs: &'a dyn FilesystemPort,
    store: &'a dyn StorePort,
    agent: &'a str,
    cwd: &'a Path,
    guest_prefix: Option<&'a str>,
    task: &'a str,
    turn: &'a str,
}

#[cfg(test)]
mod prompt_file_tests {
    use super::*;
    use wefton_testkit::TempDir;

    struct Rig {
        dir: TempDir,
        fs: wefton_host_state::fs_boundary::HostFilesystemAdapter,
        store: wefton_testkit::store::FakeStore,
    }

    impl Rig {
        fn new() -> Self {
            let dir = TempDir::new("wefton-prompt-file");
            let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).unwrap();
            Rig {
                dir,
                fs,
                store: wefton_testkit::store::FakeStore::new(),
            }
        }

        fn inbox<'a>(&'a self, task: &'a str) -> Inbox<'a> {
            Inbox {
                fs: &self.fs,
                store: &self.store,
                agent: "coder",
                cwd: &self.dir,
                guest_prefix: None,
                task,
                turn: "turn-77",
            }
        }

        fn root(&self) -> Box<dyn FilesystemBoundary> {
            boundary(&self.fs, &self.dir).unwrap()
        }
    }

    #[test]
    fn write_stores_the_prompt_file() {
        let rig = Rig::new();
        let shown = rig
            .inbox("task-1")
            .write("turn-77 note", "hello")
            .expect("a writable inbox stores the file");
        assert_eq!(shown, ".wefton-inbox/task-1--turn-77-note.md");
        let bytes = rig.root().read(Path::new(&shown)).unwrap();
        assert_eq!(bytes, b"hello");
    }

    #[test]
    fn prompt_rotation_keeps_eight_older_files_and_the_current_turn() {
        let rig = Rig::new();
        let root = rig.root();
        let mut names = Vec::new();
        for n in 0..10 {
            let turn = format!("turn-{n}");
            let inbox = Inbox {
                turn: &turn,
                ..rig.inbox("task")
            };
            names.push(inbox.write(&turn, "body").unwrap());
        }
        assert!(root.stat(Path::new(&names[0])).unwrap().is_none());
        for name in &names[1..] {
            assert_eq!(root.read_bounded(Path::new(name), 4).unwrap(), b"body");
        }
    }

    #[test]
    fn prompt_retry_never_points_at_different_content() {
        let rig = Rig::new();
        let inbox = rig.inbox("task");
        let path = inbox.write("turn", "first").unwrap();
        assert_eq!(inbox.write("turn", "first").as_ref(), Some(&path));
        assert!(inbox.write("turn", "other").is_none());
        assert_eq!(
            rig.root().read_bounded(Path::new(&path), 5).unwrap(),
            b"first"
        );
    }

    #[test]
    fn write_with_guest_prefix_returns_seat_path() {
        let rig = Rig::new();
        let inbox = Inbox {
            guest_prefix: Some("/var/lib/wefton-state"),
            ..rig.inbox("task-2")
        };
        let shown = inbox.write("turn-1", "hello guest").expect("stored");
        assert_eq!(
            shown,
            "/var/lib/wefton-state/.wefton-inbox/task-2--turn-1.md"
        );
        let bytes = rig
            .root()
            .read(Path::new(".wefton-inbox/task-2--turn-1.md"))
            .unwrap();
        assert_eq!(bytes, b"hello guest");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn state_inbox_target_maps_shared_seat_runtimes() {
        let rig = Rig::new();
        assert!(state_inbox_target(&rig.fs, &rig.dir, "a1", "github.copilot").is_none());
        assert!(state_inbox_target(&rig.fs, &rig.dir, "a1", "meta.muse").is_none());

        let root = rig.root();
        ensure_dir(root.as_ref(), Path::new("agent-state")).unwrap();
        ensure_dir(root.as_ref(), Path::new("agent-state/a1")).unwrap();
        ensure_dir(root.as_ref(), Path::new("agent-state/a1/copilot")).unwrap();
        ensure_dir(root.as_ref(), Path::new("agent-state/a1/muse")).unwrap();
        let copilot_dir = rig.dir.join("agent-state").join("a1").join("copilot");
        let muse_dir = rig.dir.join("agent-state").join("a1").join("muse");

        let copilot = state_inbox_target(&rig.fs, &rig.dir, "a1", "github.copilot").unwrap();
        assert_eq!(copilot.host_dir, copilot_dir);
        assert_eq!(
            copilot.guest_prefix.as_deref(),
            Some("/var/lib/wefton-state")
        );

        let muse = state_inbox_target(&rig.fs, &rig.dir, "a1", "meta.muse").unwrap();
        assert_eq!(muse.host_dir, muse_dir);
        assert_eq!(muse.guest_prefix.as_deref(), Some("/home/agent"));

        assert!(state_inbox_target(&rig.fs, &rig.dir, "a1", "unknown.vendor").is_none());
    }

    #[test]
    fn overflow_table_preserves_every_part_for_every_role() {
        use role_context::{MustRead, MustReadKind, rights_of};

        for role in [
            "worker",
            "reviewer",
            "researcher",
            "dispatcher",
            "integrator",
            "leader",
        ] {
            let rig = Rig::new();
            let mut pack = PackInput {
                role: role.into(),
                project_id: "project".into(),
                agent_id: "coder".into(),
                rights: rights_of(role),
                fields: Vec::new(),
                dead_ends: None,
                must_read: Vec::new(),
                required: Vec::new(),
                index: Vec::new(),
                inline_cap_chars: 1500,
                pack_ceiling_bytes: 2500,
            };
            let rows = [
                ("diff", Some(MustReadKind::Diff)),
                ("round diff", Some(MustReadKind::Diff)),
                ("spec", Some(MustReadKind::SpecFile)),
                ("prior verdict", Some(MustReadKind::PreviousVerdict)),
                ("task", Some(MustReadKind::Task)),
                ("message", None),
                ("notes", None),
                ("rework", None),
                ("acceptance", None),
                ("report", None),
                ("project_memory", None),
            ];
            let mut originals = Vec::new();
            let mut message = String::new();
            for (name, kind) in rows {
                let full = format!(
                    "BEGIN {role} {name}\n{}\nEND {role} {name}\n",
                    "中x".repeat(1200)
                );
                if let Some(kind) = kind {
                    pack.must_read.push(MustRead {
                        kind,
                        label: name.into(),
                        body: full.clone(),
                        rest: None,
                    });
                } else {
                    match name {
                        "message" => message.clone_from(&full),
                        "notes" => pack.dead_ends = Some(full.clone()),
                        _ => pack.fields.push((name.into(), full.clone())),
                    }
                }
                originals.push((name, full));
            }

            let prefix = match role {
                "researcher" | "integrator" => Some("/var/lib/wefton-state"),
                _ => None,
            };
            let inbox = Inbox {
                guest_prefix: prefix,
                ..rig.inbox("task-1")
            };
            for _ in 0..2 {
                let mut input = pack.clone();
                let mut brief = message.clone();
                let text = fit_turn(&inbox, &mut input, 0, &mut brief, None)
                    .unwrap()
                    .text;
                let full = text
                    .lines()
                    .find_map(|line| line.strip_prefix("... full pack "))
                    .and_then(|line| line.split_once(" at "))
                    .unwrap()
                    .1;
                let host_path = |path: &str| {
                    PathBuf::from(path.strip_prefix("/var/lib/wefton-state/").unwrap_or(path))
                };
                let recovery =
                    String::from_utf8(rig.root().read(&host_path(full)).unwrap()).unwrap();
                let delivered = format!("{text}\n{brief}\n{recovery}");
                for (name, expected) in &originals {
                    let part = input.must_read.iter().find(|part| &part.label == name);
                    let path = if let Some(part) = part {
                        part.rest.as_deref().unwrap()
                    } else {
                        &input
                            .index
                            .iter()
                            .find(|item| {
                                item.kind_label
                                    == format!(
                                        "full {}",
                                        if *name == "message" { "prompt" } else { name }
                                    )
                            })
                            .unwrap()
                            .path
                    };
                    assert!(
                        delivered.contains(path),
                        "{role}/{name} has no recovery path"
                    );
                    assert!(
                        !format!("{text}\n{brief}").contains(&format!("END {role} {name}")),
                        "{role}/{name} was not shortened"
                    );
                    let file = host_path(path);
                    let bytes = rig
                        .root()
                        .read(&file)
                        .unwrap_or_else(|error| panic!("{role}/{name}: {error:?}"));
                    assert_eq!(bytes, expected.as_bytes(), "{role}/{name}");
                }
                assert!(originals.len() > KEPT_FILES);
            }
        }
    }

    #[test]
    fn existing_directory_blocker_is_left_alone() {
        let rig = Rig::new();
        let inbox = rig.inbox("task-1");
        let root = rig.root();
        inbox.folder(root.as_ref()).expect("folder setup passes");
        let file = Path::new(FOLDER).join("task-1--turn-77-note.md");
        ensure_dir(root.as_ref(), &file).unwrap();
        let written = inbox.write("turn-77 note", "hello");
        assert!(written.is_none(), "a blocked write stores nothing");
        let stat = root.stat(&file).unwrap().expect("blocker still there");
        assert_eq!(stat.kind, EntryKind::Directory);
        let mut names = root.list(Path::new(FOLDER)).unwrap();
        names.sort();
        assert_eq!(
            names,
            [
                PathBuf::from(IGNORE),
                PathBuf::from("task-1--turn-77-note.md")
            ]
        );
    }

    #[test]
    fn prompt_overflow_retry_replaces_interrupted_staging_file() {
        let rig = Rig::new();
        let inbox = rig.inbox("task-1");
        let root = rig.root();
        inbox.folder(root.as_ref()).unwrap();
        let path = Path::new(FOLDER).join("task-1--turn-77.md");
        let stage = staging_path(&path, "complete text");
        root.create_file(&stage, b"complete", file_mode()).unwrap();
        assert_eq!(
            inbox.write("turn-77", "complete text").as_deref(),
            Some(".wefton-inbox/task-1--turn-77.md")
        );
        assert_eq!(root.read_bounded(&path, 20).unwrap(), b"complete text");
        assert!(root.stat(&stage).unwrap().is_none());
    }

    #[test]
    fn prompt_rotation_keeps_eight_older_files_and_rejects_name_collisions() {
        let rig = Rig::new();
        let root = rig.root();
        for name in ["", ".", ".."] {
            assert_ne!(safe_name(name), name);
        }
        let mut paths = Vec::new();
        for n in 0..10 {
            let turn = format!("turn-{n}");
            let inbox = Inbox {
                turn: &turn,
                ..rig.inbox("task-1")
            };
            let path = inbox.write(&turn, "first").unwrap();
            assert!(inbox.write(&turn, "other").is_none());
            assert_eq!(inbox.write(&turn, "first").as_ref(), Some(&path));
            paths.push(PathBuf::from(path));
        }
        assert!(root.stat(&paths[0]).unwrap().is_none());
        for path in &paths[1..] {
            assert_eq!(root.read_bounded(path, 5).unwrap(), b"first");
        }
        assert_eq!(rig.inbox("task-1").listed_files().unwrap().len(), 9);
    }

    #[test]
    fn prompt_staging_skips_foreign_bytes_and_does_not_rotate_on_failure() {
        let rig = Rig::new();
        let root = rig.root();
        let previous = rig.inbox("old-task").write("old", "previous").unwrap();
        let inbox = rig.inbox("task-1");
        let path = Path::new(FOLDER).join("task-1--turn-77.md");
        let stage = staging_path(&path, "complete");
        root.create_file(&stage, b"foreign", file_mode()).unwrap();
        let other = root
            .create_file(
                &stage.with_extension("retry.pending"),
                b"blocked",
                file_mode(),
            )
            .unwrap();
        assert!(inbox.write("turn-77", "complete").is_none());
        let listed = inbox.listed_files().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].task, "old-task");
        assert_eq!(
            root.read_bounded(Path::new(&previous), 8).unwrap(),
            b"previous"
        );
        other.remove().unwrap();
        inbox.write("turn-77", "complete").unwrap();
        assert_eq!(root.read_bounded(&path, 8).unwrap(), b"complete");
        assert_eq!(root.read_bounded(&stage, 7).unwrap(), b"foreign");
        assert!(root.stat(Path::new(&previous)).unwrap().is_none());
    }

    #[test]
    fn prompt_listing_failure_removes_the_synced_stage_before_retry() {
        let rig = Rig::new();
        let inbox = rig.inbox("task-1");
        let root = rig.root();
        let old = rig.inbox("old-task").write("prior", "saved").unwrap();
        let path = Path::new(FOLDER).join("task-1--turn-77.md");
        rig.store.reset_writes(Some(1));
        assert!(inbox.write("turn-77", "complete").is_none());
        assert!(root.stat(&path).unwrap().is_none());
        assert!(
            root.stat(&staging_path(&path, "complete"))
                .unwrap()
                .is_none()
        );
        assert_eq!(inbox.listed_files().unwrap()[0].task, "old-task");
        assert_eq!(root.read_bounded(Path::new(&old), 5).unwrap(), b"saved");
        inbox.write("turn-77", "complete").unwrap();
        assert!(root.stat(Path::new(&old)).unwrap().is_none());
    }

    #[test]
    fn write_failure_leaves_no_partial_file() {
        let rig = Rig::new();
        let inbox = rig.inbox("task-1");
        let root = rig.root();
        inbox.folder(root.as_ref()).unwrap();
        let blocked = Path::new(FOLDER).join("note.md");
        ensure_dir(root.as_ref(), &blocked).unwrap();
        assert!(
            inbox
                .store_file(root.as_ref(), "note.md", "hello")
                .is_none()
        );
        let mut entries = root.list(Path::new(FOLDER)).unwrap();
        entries.sort();
        assert_eq!(entries, [PathBuf::from(IGNORE), PathBuf::from("note.md")]);
    }
}

#[derive(Clone)]
struct Written {
    cwd: PathBuf,
    task: String,
    turn: String,
    name: String,
    hash: String,
}

impl Written {
    fn value(&self) -> JsonValue {
        JsonValue::Object(
            [
                ("cwd", self.cwd.to_string_lossy().into_owned()),
                ("task", self.task.clone()),
                ("turn", self.turn.clone()),
                ("name", self.name.clone()),
                ("hash", self.hash.clone()),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_string(), JsonValue::String(value)))
            .collect(),
        )
    }

    fn read(value: &JsonValue) -> Option<Self> {
        let JsonValue::Object(fields) = value else {
            return None;
        };
        let get = |key| match fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        };
        Some(Self {
            cwd: get("cwd")?.into(),
            task: get("task")?,
            turn: get("turn")?,
            name: get("name")?,
            hash: get("hash")?,
        })
    }
}

impl Inbox<'_> {
    fn listed_files(&self) -> Result<Vec<Written>, WeftonError> {
        let row = self.store.get(WRITTEN, self.agent)?;
        Ok(match row.as_ref().and_then(|row| row.fields.get("files")) {
            Some(JsonValue::Array(files)) => files
                .iter()
                .take(KEPT_FILES + MAX_TURN_FILES)
                .filter_map(Written::read)
                .collect(),
            _ => Vec::new(),
        })
    }

    fn save(&self, files: &[Written]) -> Result<(), WeftonError> {
        let value = JsonValue::Array(files.iter().map(Written::value).collect());
        if self.store.get(WRITTEN, self.agent)?.is_none() {
            self.store.insert(
                WRITTEN,
                &InsertRecord {
                    id: self.agent.into(),
                    fields: BTreeMap::from([("files".into(), value)]),
                },
            )?;
            return Ok(());
        }
        self.store.update(WRITTEN, self.agent, None, &mut |row| {
            row.fields.insert("files".into(), value.clone());
            Ok(Some(row.clone()))
        })?;
        Ok(())
    }

    /// Remove a listed file, only while it still holds what was written.
    fn remove(&self, old: &Written) {
        let Ok(root) = boundary(self.fs, &old.cwd) else {
            return;
        };
        let folder = Path::new(FOLDER);
        let path = folder.join(&old.name);
        if old.name != safe_name(&old.name) {
            return;
        }
        if let Ok(Some(identity)) = root.stat(&path)
            && let Ok(file) = root.acquire_owned(&path, &identity, "prompt-overflow")
            && file
                .read_bounded(MAX_FILE_BYTES)
                .is_ok_and(|bytes| hash(&bytes) == old.hash)
        {
            let _ = file.remove();
        }
    }

    /// Keep every file named by the current turn, alongside a bounded history.
    /// The session host holds the seat lock while preparing and using these files.
    fn keep(&self, new: Written) -> Result<Vec<Written>, WeftonError> {
        let (mut current, older): (Vec<_>, Vec<_>) = self
            .listed_files()?
            .into_iter()
            .filter(|old| old.name != new.name || old.cwd != new.cwd)
            .partition(|old| old.turn == self.turn && old.task == self.task && old.cwd == self.cwd);
        if current.len() == MAX_TURN_FILES {
            return Err(unavailable("turn_prompt_file_count_exceeded"));
        }
        current.push(new);
        let (mut kept, mut gone): (Vec<_>, Vec<_>) = older
            .into_iter()
            .partition(|old| old.task == self.task && old.cwd == self.cwd);
        let extra = kept.len().saturating_sub(KEPT_FILES);
        gone.extend(kept.drain(..extra));
        kept.extend(current);
        self.save(&kept)?;
        for old in &gone {
            self.remove(old);
        }
        Ok(kept)
    }

    /// The folder ignores itself, so it never makes the work tree look changed.
    /// A folder of that name that does not is somebody else's.
    fn folder(&self, root: &dyn FilesystemBoundary) -> Option<()> {
        let folder = Path::new(FOLDER);
        ensure_dir(root, folder).ok()?;
        let ignore = folder.join(IGNORE);
        if root.stat(&ignore).ok()?.is_some() {
            return root
                .read_bounded(&ignore, IGNORE_ALL.len() + 1)
                .is_ok_and(|bytes| bytes == IGNORE_ALL)
                .then_some(());
        }
        if !root.list_entries_bounded(folder, 1, 255).ok()?.is_empty() {
            return None;
        }
        root.create_file(&ignore, IGNORE_ALL, file_mode())
            .ok()?
            .sync()
            .ok()
    }

    /// Publish only after writing and syncing a sibling file. A retry never
    /// mistakes a partly written staging file for a published prompt.
    fn store_file(&self, root: &dyn FilesystemBoundary, name: &str, text: &str) -> Option<()> {
        let path = Path::new(FOLDER).join(name);
        let destination = &mut *root.new_rename_destination(&path).ok()?;
        let temp = staging_path(&path, text);
        // Leave unrelated bytes alone. A single alternate keeps a blocked
        // staging name from stranding this turn without scanning the inbox.
        let alternate = temp.with_extension("retry.pending");
        let stage = [temp, alternate]
            .into_iter()
            .find(|candidate| match root.stat(candidate) {
                Ok(None) => true,
                Ok(Some(identity)) if identity.kind == EntryKind::File => {
                    let Ok(file) = root.acquire_owned(candidate, &identity, "prompt-staging")
                    else {
                        return false;
                    };
                    file.read_bounded(text.len())
                        .is_ok_and(|partial| text.as_bytes().starts_with(&partial))
                        && file.remove().is_ok()
                }
                _ => false,
            })?;
        let mut file = root
            .create_file(&stage, text.as_bytes(), file_mode())
            .ok()?;
        // Rotate only once the file is ready, but list it before publication
        // so a crash after rename never leaves an untracked final file.
        let listed = file.sync().and_then(|()| {
            self.keep(Written {
                cwd: self.cwd.to_path_buf(),
                task: self.task.to_string(),
                turn: self.turn.to_string(),
                name: name.to_string(),
                hash: hash(text.as_bytes()),
            })
        });
        let Ok(mut listed) = listed else {
            let _ = file.remove();
            return None;
        };
        if file.rename(destination).and_then(|()| file.sync()).is_err() {
            // An ambiguous rename may already have installed the file.
            // Only retract its entry when removal is confirmed.
            if file.remove().is_ok() {
                listed.pop();
                let _ = self.save(&listed);
            }
            return None;
        }
        Some(())
    }

    fn shown_path(&self, file: &str) -> String {
        match self.guest_prefix {
            Some(prefix) => format!("{prefix}/{FOLDER}/{file}"),
            None => format!("{FOLDER}/{file}"),
        }
    }

    /// Write `text` as `name`; `None` when it cannot be done.
    fn write(&self, name: &str, text: &str) -> Option<String> {
        if text.len() > MAX_FILE_BYTES {
            return None;
        }
        let root = boundary(self.fs, self.cwd).ok()?;
        self.folder(root.as_ref())?;
        let file = safe_name(&format!("{}--{}.md", safe(self.task), safe(name)));
        let shown = self.shown_path(&file);
        let path = Path::new(FOLDER).join(&file);
        if let Some(identity) = root.stat(&path).ok()? {
            // The same turn prepared again finds its own file.
            return root
                .acquire_owned(&path, &identity, "prompt-overflow")
                .ok()?
                .read_bounded(text.len())
                .is_ok_and(|bytes| bytes == text.as_bytes())
                .then_some(shown);
        }
        self.store_file(root.as_ref(), &file, text)?;
        Some(shown)
    }
}

fn staging_path(path: &Path, text: &str) -> PathBuf {
    path.with_extension(format!("{}.pending", &hash(text.as_bytes())[..16]))
}

/// Every character a written file name may hold.
fn safe_name(name: &str) -> String {
    if matches!(name, "" | "." | "..") {
        return "-".into();
    }
    name.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') => c,
            _ => '-',
        })
        .collect()
}

fn resolve_targets(
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
    cwd: &Path,
    review_scratch: Option<&Path>,
) -> [Option<Target>; 3] {
    let repo = coordinator
        ._store
        .store()
        .get("projects", &key.project_id)
        .ok()
        .flatten()
        .and_then(|row| match row.fields.get("repo") {
            Some(JsonValue::String(repo)) => Some(PathBuf::from(repo)),
            _ => None,
        });
    let fs = coordinator._store.filesystem();
    let scratch = review_scratch.map(|host_dir| {
        let guest_dir = if cfg!(target_os = "linux") {
            "/tmp".into()
        } else {
            super::pack_lists::shown_path(host_dir)
        };
        Target {
            host_dir: host_dir.into(),
            guest_prefix: Some(guest_dir),
        }
    });
    let workdir = private(fs, cwd, &coordinator._data_dir, repo.as_deref()).then(|| Target {
        host_dir: cwd.into(),
        guest_prefix: None,
    });
    [
        scratch,
        workdir,
        state_inbox_target(
            fs,
            &coordinator._data_dir,
            &key.agent_id,
            &key.runtime_plugin_id,
        ),
    ]
}

fn task_for_message(store: &dyn StorePort, message_id: &str) -> Option<String> {
    store
        .get("messages", message_id)
        .ok()
        .flatten()
        .and_then(|row| match row.fields.get("task_id") {
            Some(JsonValue::String(id)) => Some(id.clone()),
            _ => None,
        })
}

fn unavailable(reason: &str) -> WeftonError {
    let mut error = super::turn_context_error(ErrorCode::IoError, reason);
    error.message =
        "The complete prompt could not be made readable in this seat / 無法讓此席位讀取完整提示"
            .into();
    error
}

fn field_cap(name: &str, cap: usize) -> usize {
    if name == "project_memory" {
        cap.min(wefton_session_rules::project_memory::MEMORY_PACK_MAX_BYTES)
    } else {
        cap
    }
}

fn notes_cap(cap: usize) -> usize {
    cap.min(role_context::dead_ends::MAX_DEAD_END_CHARS)
}

/// The fields before `seat_fields` stand whole in the pack: a file named after
/// the turn would change the part of the prompt that every turn shares.
fn requires_storage(
    pack: &PackInput,
    seat_fields: usize,
    message: &str,
    rendered: &RenderedPack,
) -> bool {
    let limit = pack.inline_cap_chars;
    message.chars().count() > limit
        || pack.fields[seat_fields..]
            .iter()
            .any(|(name, value)| value.chars().count() > field_cap(name, limit))
        || pack
            .dead_ends
            .as_deref()
            .is_some_and(|notes| notes.chars().count() > notes_cap(limit))
        || rendered.rest_not_stored
        || rendered.index_omitted
        || rendered.cut_at_ceiling
}

/// Fit the complete pack before any prompt is submitted to the runtime.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
    cwd: &Path,
    review_scratch: Option<&Path>,
    full_notes: Option<&str>,
    pack: &mut PackInput,
    seat_fields: usize,
    turn: &mut TurnRequest,
) -> Result<RenderedPack, WeftonError> {
    let rendered = role_context::render_pack_with_prefix(pack, seat_fields);
    if full_notes.is_none() && !requires_storage(pack, seat_fields, &turn.text, &rendered) {
        return Ok(rendered);
    }
    let store = coordinator._store.project_store(&key.project_id)?;
    let task = task_for_message(store, &turn.message_id);
    let mut failure = unavailable("turn_prompt_no_readable_folder");
    for target in resolve_targets(coordinator, key, cwd, review_scratch)
        .into_iter()
        .flatten()
    {
        let inbox = Inbox {
            fs: coordinator._store.filesystem(),
            store,
            agent: &key.agent_id,
            cwd: &target.host_dir,
            guest_prefix: target.guest_prefix.as_deref(),
            task: task.as_deref().unwrap_or("turn"),
            turn: &turn.turn_id,
        };
        let mut staged_pack = pack.clone();
        let mut staged_message = turn.text.clone();
        match fit_turn(
            &inbox,
            &mut staged_pack,
            seat_fields,
            &mut staged_message,
            full_notes,
        ) {
            Ok(rendered) => {
                *pack = staged_pack;
                turn.text = staged_message;
                return Ok(rendered);
            }
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

fn fit_turn(
    inbox: &Inbox<'_>,
    pack: &mut PackInput,
    seat_fields: usize,
    message: &mut String,
    full_notes: Option<&str>,
) -> Result<RenderedPack, WeftonError> {
    let limit = pack.inline_cap_chars;
    let id = inbox.turn;
    let mut fit = |name: &str, label: &str, value: &mut String, cap: usize| {
        if value.chars().count() > cap {
            let file = inbox
                .write(label, value)
                .ok_or_else(|| unavailable("turn_prompt_file_unavailable"))?;
            pack.index.push(IndexItem {
                path: file.clone(),
                kind_label: format!("full {name}"),
                bytes: Some(value.len() as u64),
            });
            *value = excerpt(value, &file, cap);
        }
        Ok::<_, WeftonError>(())
    };
    for (name, value) in &mut pack.fields[seat_fields..] {
        let label = if name == "rework" {
            format!("{id}-rework")
        } else {
            format!("{id}-field-{name}")
        };
        fit(name, &label, value, field_cap(name, limit))?;
    }
    if full_notes.is_none()
        && let Some(notes) = &mut pack.dead_ends
    {
        fit("notes", &format!("{id}-notes"), notes, notes_cap(limit))?;
    }
    fit("prompt", id, message, limit)?;
    if let Some(notes) = full_notes {
        let file = inbox
            .write(&format!("{id}-notes"), notes)
            .ok_or_else(|| unavailable("turn_prompt_file_unavailable"))?;
        pack.index.push(IndexItem {
            path: file,
            kind_label: "full dead ends".into(),
            bytes: Some(notes.len() as u64),
        });
    }

    let shortened_unstored =
        role_context::render_pack_with_prefix(pack, seat_fields).rest_not_stored;

    for (index, part) in pack.must_read.iter_mut().enumerate() {
        if part.rest.is_none()
            && !part.body.is_empty()
            && (shortened_unstored || part.body.chars().count() > limit)
        {
            let file = inbox
                .write(&format!("{id}-part-{index}"), &part.body)
                .ok_or_else(|| unavailable("turn_prompt_file_unavailable"))?;
            pack.index.push(IndexItem {
                path: file.clone(),
                kind_label: format!("full {}", part.label),
                bytes: Some(part.body.len() as u64),
            });
            part.rest = Some(file);
        }
    }
    let mut rendered = role_context::render_pack_with_prefix(pack, seat_fields);
    if rendered.rest_not_stored {
        return Err(unavailable("turn_prompt_body_unavailable"));
    }
    if rendered.cut_at_ceiling || rendered.index_omitted {
        let full = role_context::render_pack_uncapped(pack);
        let file = inbox
            .write(&format!("{id}-full-pack"), &full)
            .ok_or_else(|| unavailable("turn_prompt_pack_unavailable"))?;
        let pointer = format!(
            "\n... full pack ({} bytes) at {file}\nRead the full pack before you act. / 在採取行動前請閱讀完整內容。",
            full.len()
        );
        // The pointer is part of the first page. Let the renderer keep
        // its UTF-8 boundaries, tier ordering and separate dead-ends budget.
        let ceiling = pack.pack_ceiling_bytes;
        pack.pack_ceiling_bytes = ceiling
            .checked_sub(pointer.len())
            .ok_or_else(|| unavailable("turn_prompt_pack_unavailable"))?;
        rendered = role_context::render_pack_with_prefix(pack, seat_fields);
        pack.pack_ceiling_bytes = ceiling;
        rendered.text.push_str(&pointer);
    }
    Ok(rendered)
}

/// The pointer comes first so that a smaller pack can keep the way to the
/// full message even when it drops the excerpt.
fn excerpt(text: &str, file: &str, limit: usize) -> String {
    let bytes = text.len();
    let found = match listed(text) {
        0 => String::new(),
        n => format!(", {n} listed items"),
    };
    let heading = format!(
        "[Not all of this message is shown here. Read the whole of it in the file {file} ({bytes} bytes{found}) before you act.]"
    );
    let head: String = text
        .chars()
        .take(HEAD_CHARS.min(limit.saturating_sub(heading.chars().count() + 2)))
        .collect();
    format!("{heading}\n\n{head}")
}

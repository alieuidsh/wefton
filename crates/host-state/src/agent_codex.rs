use rustix::fs::{Mode, OFlags, fstat, mkdirat, open, openat};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_execution_ports::transport::LaunchScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::PinnedEntry;
use wefton_state_ports::store::{StatePorts, StoredRecord};

fn denied(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "agent Codex directory unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn directory_error(leaf: &str, mut error: WeftonError) -> WeftonError {
    if leaf == "muse" && error.message == "agent Codex directory unavailable" {
        error.message =
            "meta.muse agent directory unavailable / meta.muse 的代理程式目錄無法使用".into();
    }
    if leaf == AGY_LEAF && error.message == "agent Codex directory unavailable" {
        error.message =
            "google.agy agent directory unavailable / google.agy 的代理程式目錄無法使用".into();
    }
    error
}
fn segment(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
// agy-alias-reviewed: executable leaf used for the antigravity runtime.
const AGY_LEAF: &str = "agy";
// agy-alias-reviewed: documentation of the runtime executable leaf.
// The runtime executable is named "agy".

fn runtime_dir(runtime: &str) -> Option<&'static str> {
    match runtime {
        "openai.codex" => Some("codex"),
        "meta.muse" => Some("muse"),
        "github.copilot" => Some("copilot"),
        "xai.grok" => Some("grok"),
        "google.agy" => Some(AGY_LEAF),
        "pi.pi" => Some("pi"),
        id if id.starts_with("unverified.") => Some("community"),
        _ => None,
    }
}

/// What may lie in one runtime's state folder between turns, as paths
/// relative to that folder. Anything on neither list is removed on acquire;
/// a name `drop` does not know either is also counted, so that a new CLI
/// version that needs a new file is seen at once. A file that can name a
/// command, a hook, a server or a skill is never kept.
struct StateRow {
    leaf: &'static str,
    /// What the CLI needs to go on with its own conversation or sign-in.
    keep: &'static [&'static str],
    /// Written by wefton itself before this acquire (the instruction file, a
    /// sign-in mount point).
    product: &'static [&'static str],
    /// Known names that are removed, the mount points of the skills among them.
    drop: &'static [&'static str],
}

/// A SQLite database whose name carries a schema number, with its journals.
const DATABASES: &str = "{databases}";

const STATE_TABLE: &[StateRow] = &[
    // Names seen in the state folders of running Codex agents.
    StateRow {
        leaf: "codex",
        keep: &[
            "auth.json",
            "sessions",
            DATABASES,
            "installation_id",
            ".sandbox_migration",
            "thread-writer-locks",
        ],
        product: &["AGENTS.md"],
        drop: &[
            ".agents",
            "config.toml",
            "cache",
            "models_cache.json",
            "tmp",
            "shell_snapshots",
            "skills",
            "plugins",
            "log",
            "history.jsonl",
            "version.json",
            ".sqlite-maintenance.lock",
        ],
    },
    // Names seen in the state folders of running Muse agents; the sign-in
    // mount point comes from the runtime profile.
    StateRow {
        leaf: "muse",
        keep: &[
            "muse/auth.json",
            // The seat's private sign-in copy. A
            // policy issued after the launch's own authorize acquires
            // this folder again, and that scrub must not take the copy
            // the turn was just given (as grok's keeps its own).
            ".config/muse/auth.json",
            ".local/share/muse/sessions",
            ".local/share/muse/session-index.db",
            ".local/share/muse/session-index.db-shm",
            ".local/share/muse/session-index.db-wal",
            ".local/share/muse/runtime/muse/sessions",
        ],
        product: &[],
        drop: &[
            ".agents",
            ".local/share/muse/local-tracing",
            ".local/share/muse/model-catalog",
            ".local/share/muse/plugins",
            ".local/share/muse/skills",
            ".local/share/muse/session-server",
            ".local/share/muse/runtime/muse/attach",
            ".local/share/muse/runtime/muse/.session-registry.mutation.lock",
            // The seat's own config folder stays, for the copy above;
            // the vendor's lock and settings beside it are still dropped.
            ".config/muse/.auth.json.lock",
            ".config/muse/settings.json",
            ".cache",
            ".muse",
        ],
    },
    // Not seen on a real CLI: GROK_HOME from the runtime profile, the
    // sessions folder from the host sign-in binds.
    StateRow {
        leaf: "grok",
        keep: &[".grok/auth.json", ".grok/sessions"],
        product: &[],
        drop: &[
            ".grok/config.toml",
            ".grok/skills",
            ".grok/hooks",
            ".grok/plugins",
            ".grok/logs",
            ".cache",
        ],
    },
    // An ACP launch has its COPILOT_HOME in this folder: the copy of the
    // sign-in file (a renewal that a dead launch left is still to be taken
    // back, so it must outlive this) and the CLI's own conversations. The
    // other names were seen on a real CLI.
    StateRow {
        leaf: "copilot",
        keep: &[
            "hosts.json",
            "apps.json",
            ".copilot/config.json",
            ".copilot/session-state",
        ],
        product: &[],
        drop: &[
            ".agents",
            ".config",
            ".cache",
            ".copilot/config.json.account-roster.lock",
            ".copilot/installed-plugins",
            ".copilot/logs",
            ".copilot/mcp-config.json",
            ".copilot/settings.json",
            ".copilot/settings.json.lock",
        ],
    },
    // Not seen on a real CLI: the mount point comes from the runtime
    // profile; its conversations live in that sign-in mount.
    StateRow {
        leaf: AGY_LEAF,
        keep: &[],
        product: &[".gemini/antigravity-cli"],
        drop: &[".gemini/settings.json", ".cache", ".config"],
    },
    // pi opens its one conversation again from `sessions`. The turn's own
    // configuration and socket carry its token; settings, extensions and
    // skills can name commands: none of them outlives a turn.
    StateRow {
        leaf: "pi",
        keep: &["sessions"],
        product: &[],
        drop: &[
            "models.json",
            "relay.sock",
            "auth.json",
            "settings.json",
            "extensions",
            "skills",
            "prompts",
            "themes",
            "tools",
            "bin",
            ".cache",
            ".config",
        ],
    },
    // A community CLI keeps its state in its sign-in mount.
    StateRow {
        leaf: "community",
        keep: &[],
        product: &[],
        drop: &[],
    },
];

/// The folder of the prompt files a turn's message names. The turn writes
/// them before a one-shot CLI is started, so the acquire of that start must
/// leave them; the writer bounds and removes them itself.
const PROMPT_FILES: &str = ".wefton-inbox";

/// How many removed names one record carries.
const NAMED: usize = 5;

/// The names the table did not know, removed on acquire.
#[derive(Debug, Default, PartialEq, Eq)]
struct Unknown {
    count: usize,
    names: Vec<String>,
}

fn listed(list: &[&str], relative: &str) -> bool {
    list.iter().any(|entry| {
        if *entry == DATABASES {
            database(relative)
        } else {
            *entry == relative
        }
    })
}

/// `<name>_<n>.sqlite`, or its `-shm` / `-wal`, at the top of the folder.
fn database(relative: &str) -> bool {
    let name = relative
        .strip_suffix("-shm")
        .or_else(|| relative.strip_suffix("-wal"))
        .unwrap_or(relative);
    name.strip_suffix(".sqlite")
        .and_then(|stem| stem.rsplit_once('_'))
        .is_some_and(|(stem, number)| {
            !stem.is_empty()
                && !stem.contains('/')
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// Remove everything the runtime's row does not keep. Fails closed: when
/// anything cannot be removed, the launch is refused rather than running
/// with a previous turn's leftovers.
fn scrub_leaf(leaf_dir: &Path, leaf: &str, mounts: &[PathBuf]) -> Result<Unknown, WeftonError> {
    let row = STATE_TABLE
        .iter()
        .find(|row| row.leaf == leaf)
        .ok_or_else(|| denied("agent_state_unconfirmed"))?;
    let mut unknown = Unknown::default();
    let mounts: Vec<String> = mounts
        .iter()
        .filter_map(|mount| mount.to_str().map(str::to_owned))
        .collect();
    scrub_folder(leaf_dir, "", row, &mounts, &mut unknown)?;
    Ok(unknown)
}

fn scrub_folder(
    dir: &Path,
    prefix: &str,
    row: &StateRow,
    mounts: &[String],
    unknown: &mut Unknown,
) -> Result<(), WeftonError> {
    let failed = |_| denied("agent_state_unconfirmed");
    let mut entries = std::fs::read_dir(dir)
        .map_err(failed)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let relative = format!("{prefix}{}", name.to_string_lossy());
        let kind = entry.file_type().map_err(failed)?;
        // A name outside Unicode is on no list; a link or a special file
        // is never state, whatever it is called.
        let plain = name.to_str().is_some() && (kind.is_file() || kind.is_dir());
        if plain && (listed(row.keep, &relative) || listed(row.product, &relative)) {
            continue;
        }
        if plain && kind.is_dir() && relative == PROMPT_FILES {
            continue;
        }
        // A sign-in mount point of this launch, and the folders above it.
        if plain && mounts.contains(&relative) {
            continue;
        }
        if plain && kind.is_dir() && !listed(row.drop, &relative) {
            let below = format!("{relative}/");
            if row
                .keep
                .iter()
                .chain(row.product)
                .chain(row.drop)
                .any(|listed| listed.starts_with(&below))
                || mounts.iter().any(|mount| mount.starts_with(&below))
            {
                scrub_folder(&entry.path(), &below, row, mounts, unknown)?;
                continue;
            }
        }
        if !listed(row.drop, &relative) {
            unknown.count += 1;
            if unknown.names.len() < NAMED {
                unknown.names.push(relative.chars().take(120).collect());
            }
        }
        // Links are never followed: a link is removed as a link.
        if kind.is_dir() {
            std::fs::remove_dir_all(entry.path()).map_err(failed)?;
        } else {
            std::fs::remove_file(entry.path()).map_err(failed)?;
        }
    }
    Ok(())
}

/// Put the unknown names of one acquire into the audit record of the turn.
fn record_unknown(
    state: &dyn StatePorts,
    scope: &LaunchScope,
    leaf: &str,
    unknown: &Unknown,
) -> Result<(), WeftonError> {
    if unknown.count == 0 {
        return Ok(());
    }
    let text = |value: &str| JsonValue::String(value.to_owned());
    let data = JsonValue::Object(
        [
            ("sessionId".to_owned(), text(&scope.session_id)),
            ("folder".to_owned(), text(leaf)),
            (
                "count".to_owned(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    unknown.count as u64,
                )),
            ),
            (
                "names".to_owned(),
                JsonValue::Array(unknown.names.iter().map(|name| text(name)).collect()),
            ),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", scope.agent_id),
        "agent_state.unknown_removed",
        &JsonValue::Null,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {}).map(|_| ())
}

fn member(
    state: &dyn StatePorts,
    scope: &LaunchScope,
) -> Result<(StoredRecord, &'static str), WeftonError> {
    if !segment(&scope.agent_id)
        || scope.project_id.is_empty()
        || scope.project_id.len() > 512
        || scope.session_id.is_empty()
    {
        return Err(denied("agent_scope_invalid"));
    }
    let row = state
        .project_store(&scope.project_id)?
        .get("agents", &scope.agent_id)?
        .ok_or_else(|| denied("agent_not_found"))?;
    let leaf = match row.fields.get("runtimePluginId") {
        Some(JsonValue::String(runtime)) => runtime_dir(runtime),
        _ => None,
    }
    .ok_or_else(|| denied("agent_scope_mismatch"))?;
    if row.id != scope.agent_id
        || !matches!(row.fields.get("projectId"), Some(JsonValue::String(v)) if v == &scope.project_id)
    {
        return Err(denied("agent_scope_mismatch"));
    }
    Ok((row, leaf))
}
fn directory(parent: &File, name: &str, create: bool) -> Result<(File, bool), WeftonError> {
    let mut created = false;
    if create {
        match mkdirat(parent, name, Mode::from_bits_truncate(0o700)) {
            Ok(()) => {
                parent
                    .sync_all()
                    .map_err(|_| denied("agent_directory_unconfirmed"))?;
                created = true;
            }
            Err(rustix::io::Errno::EXIST) => {}
            Err(_) => return Err(denied("agent_directory_unavailable")),
        }
    }
    let file = File::from(
        openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| denied("agent_directory_unavailable"))?,
    );
    let stat = fstat(&file).map_err(|_| denied("agent_directory_unavailable"))?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o7777 != 0o700 {
        return Err(denied("agent_directory_not_private"));
    }
    Ok((file, created))
}
fn project_marker(dir: &File, project: &str, create: bool) -> Result<(), WeftonError> {
    let name = ".project";
    if create {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut file = File::from(
            openat(dir, name, flags, Mode::from_bits_truncate(0o600))
                .map_err(|_| denied("agent_owner_unconfirmed"))?,
        );
        file.write_all(project.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| dir.sync_all())
            .map_err(|_| denied("agent_owner_unconfirmed"))?;
    }
    let mut file = File::from(
        openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|_| denied("agent_owner_unconfirmed"))?,
    );
    let stat = fstat(&file).map_err(|_| denied("agent_owner_unconfirmed"))?;
    if stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & libc::S_IFMT != libc::S_IFREG
        || stat.st_mode & 0o7777 != 0o600
        || stat.st_nlink != 1
    {
        return Err(denied("agent_owner_unconfirmed"));
    }
    let mut contents = Vec::new();
    Read::by_ref(&mut file)
        .take(513)
        .read_to_end(&mut contents)
        .map_err(|_| denied("agent_owner_unconfirmed"))?;
    if contents != project.as_bytes() {
        return Err(denied("agent_owner_mismatch"));
    }
    Ok(())
}
fn root(path: &Path) -> Result<(File, Box<dyn PinnedEntry>), WeftonError> {
    if !path.is_absolute() || std::fs::canonicalize(path).ok().as_deref() != Some(path) {
        return Err(denied("agent_root_invalid"));
    }
    let pin = crate::fs_identity::checked_path(path, false)?;
    pin.check()?;
    let dir = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| denied("agent_root_invalid"))?,
    );
    let stat = fstat(&dir).map_err(|_| denied("agent_root_invalid"))?;
    let identity = pin.identity().ok_or_else(|| denied("agent_root_invalid"))?;
    if stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_dev != identity.device
        || stat.st_ino != identity.inode
    {
        return Err(denied("agent_root_owner_mismatch"));
    }
    pin.check()?;
    Ok((dir, Box::new(pin)))
}
struct Directory {
    root: File,
    root_pin: Box<dyn PinnedEntry>,
    dirs: [File; 3],
    path: PathBuf,
    root_path: PathBuf,
    project: String,
    agent: String,
    leaf: &'static str,
}
impl Directory {
    fn acquire(
        root_path: &Path,
        project: &str,
        agent: &str,
        leaf: &'static str,
    ) -> Result<Self, WeftonError> {
        if !segment(agent) || project.is_empty() || project.len() > 512 {
            return Err(denied("agent_scope_invalid"));
        }
        let (root, root_pin) = root(root_path)?;
        let (base, _) = directory(&root, "agent-state", true)?;
        let (agent_dir, created) = directory(&base, agent, true)?;
        project_marker(&agent_dir, project, created)?;
        let (owned, _) = directory(&agent_dir, leaf, true)?;
        let value = Self {
            root,
            root_pin,
            dirs: [base, agent_dir, owned],
            path: root_path.join("agent-state").join(agent).join(leaf),
            root_path: root_path.to_path_buf(),
            project: project.into(),
            agent: agent.into(),
            leaf,
        };
        value.check()?;
        Ok(value)
    }
    fn check(&self) -> Result<(), WeftonError> {
        self.root_pin.check()?;
        let mut parent = &self.root;
        for (name, saved) in ["agent-state", self.agent.as_str(), self.leaf]
            .into_iter()
            .zip(&self.dirs)
        {
            let (current, _) = directory(parent, name, false)?;
            let (a, b) = (
                fstat(saved).map_err(|_| denied("agent_directory_changed"))?,
                fstat(&current).map_err(|_| denied("agent_directory_changed"))?,
            );
            if a.st_dev != b.st_dev || a.st_ino != b.st_ino {
                return Err(denied("agent_directory_changed"));
            }
            parent = saved;
        }
        project_marker(&self.dirs[1], &self.project, false)?;
        self.root_pin.check()
    }
}
pub struct AgentCodexOwner {
    state: Arc<dyn StatePorts>,
    data_root: PathBuf,
}
pub struct AgentCodexLease {
    state: Arc<dyn StatePorts>,
    scope: LaunchScope,
    agent: StoredRecord,
    directory: Directory,
}
impl AgentCodexOwner {
    pub fn new(state: Arc<dyn StatePorts>, data_root: PathBuf) -> Result<Self, WeftonError> {
        let _ = root(&data_root)?;
        if state.filesystem().bound_data_root()? != data_root {
            return Err(denied("agent_root_mismatch"));
        }
        Ok(Self { state, data_root })
    }
    #[rustfmt::skip]
    pub fn data_root(&self) -> &Path { &self.data_root }
    pub fn acquire(&self, scope: &LaunchScope) -> Result<AgentCodexLease, WeftonError> {
        if self.state.filesystem().bound_data_root()? != self.data_root {
            return Err(denied("agent_root_mismatch"));
        }
        let (agent, leaf) = member(self.state.as_ref(), scope)?;
        let directory =
            Directory::acquire(&self.data_root, &scope.project_id, &scope.agent_id, leaf)
                .map_err(|error| directory_error(leaf, error))?;
        // An agent's state belongs to this agent alone, and only the
        // CLI's own state files are kept: what a previous turn left
        // behind is removed before the launch sees it.
        let lease = AgentCodexLease {
            state: self.state.clone(),
            scope: scope.clone(),
            agent,
            directory,
        };
        lease.revalidate(scope)?;
        // A community CLI's sign-in mount points are known only to the
        // launch, which clears that folder once it has walked them.
        if leaf != "community" {
            lease.scrub(&[])?;
        }
        Ok(lease)
    }
}
impl AgentCodexLease {
    /// Prepare the guest login mount under the held state directory while the
    /// session owns the agent lock. Older launches may have left 0755 folders.
    pub fn prepare_community_login(&self, relative: &Path) -> rustix::io::Result<()> {
        use rustix::io::Errno;
        if self.directory.leaf != "community" || relative.as_os_str().is_empty() {
            return Err(Errno::INVAL);
        }
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut parent = rustix::io::fcntl_dupfd_cloexec(&self.directory.dirs[2], 0)?;
        for part in relative.components() {
            let std::path::Component::Normal(name) = part else {
                return Err(Errno::INVAL);
            };
            parent = match openat(&parent, name, flags, Mode::empty()) {
                Err(Errno::NOENT) => {
                    mkdirat(&parent, name, Mode::RWXU)?;
                    openat(&parent, name, flags, Mode::empty())?
                }
                result => result?,
            };
        }
        Ok(())
    }

    /// Clear the state folder down to its row of the table, keeping the
    /// launch's own mount points (`mounts`, relative to the folder).
    pub fn scrub(&self, mounts: &[PathBuf]) -> Result<(), WeftonError> {
        let leaf = self.directory.leaf;
        let unknown = scrub_leaf(&self.directory.path, leaf, mounts)
            .map_err(|error| directory_error(leaf, error))?;
        record_unknown(self.state.as_ref(), &self.scope, leaf, &unknown)
    }

    pub fn revalidate(&self, scope: &LaunchScope) -> Result<(), WeftonError> {
        if scope.project_id != self.scope.project_id
            || scope.agent_id != self.scope.agent_id
            || self.state.filesystem().bound_data_root()? != self.directory.root_path
            || member(self.state.as_ref(), scope)?.0 != self.agent
        {
            return Err(denied("agent_scope_changed"));
        }
        self.directory
            .check()
            .map_err(|error| directory_error(self.directory.leaf, error))
    }
    pub fn path(&self) -> &Path {
        &self.directory.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn directory_is_private_and_exclusive_to_project_agent_key() {
        let root = tempfile::tempdir().unwrap();
        let first = Directory::acquire(root.path(), "project-a", "agent_a", "codex").unwrap();
        assert_eq!(first.path, root.path().join("agent-state/agent_a/codex"));
        for path in [
            root.path().join("agent-state"),
            root.path().join("agent-state/agent_a"),
            first.path.clone(),
        ] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o7777,
                0o700
            );
        }
        std::fs::write(first.path.join("auth.json"), "private").unwrap();
        assert!(Directory::acquire(root.path(), "project-b", "agent_a", "codex").is_err());
        let second = Directory::acquire(root.path(), "project-b", "agent_b", "codex").unwrap();
        assert!(!second.path.join("auth.json").exists());
        assert!(first.check().is_ok());
        assert!(Directory::acquire(root.path(), "project-a", "../escape", "codex").is_err());
    }
    #[test]
    fn directory_refuses_symlinks_and_unowned_existing_state() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("agent-state")).unwrap();
        std::fs::set_permissions(
            root.path().join("agent-state"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        crate::link_fixture::security_redirect(
            outside.path(),
            &root.path().join("agent-state/agent_a"),
        )
        .unwrap();
        assert!(Directory::acquire(root.path(), "project-a", "agent_a", "codex").is_err());
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
        std::fs::remove_file(root.path().join("agent-state/agent_a")).unwrap();
        std::fs::create_dir(root.path().join("agent-state/agent_a")).unwrap();
        std::fs::set_permissions(
            root.path().join("agent-state/agent_a"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        assert!(Directory::acquire(root.path(), "project-a", "agent_a", "codex").is_err());
    }
    #[test]
    fn retained_directory_detects_replacement_and_permission_change() {
        let root = tempfile::tempdir().unwrap();
        let lease = Directory::acquire(root.path(), "project-a", "agent_a", "codex").unwrap();
        std::fs::set_permissions(&lease.path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(lease.check().is_err());
        std::fs::set_permissions(&lease.path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let saved = lease.path.with_file_name("old-codex");
        std::fs::rename(&lease.path, saved).unwrap();
        std::fs::create_dir(&lease.path).unwrap();
        std::fs::set_permissions(&lease.path, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(lease.check().is_err());
    }

    #[test]
    fn project_marker_fifo_refuses_without_blocking() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent-state/agent_a");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::set_permissions(
            root.path().join("agent-state"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&agent_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let fifo = agent_dir.join(".project");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let dir = File::from(
            rustix::fs::open(
                &agent_dir,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .unwrap(),
        );
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let refused = project_marker(&dir, "project-a", false);
            let _ = done_tx.send(refused.is_err());
        });
        let refused_without_blocking = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("FIFO open must not block acquisition");
        assert!(refused_without_blocking);
    }
}

#[cfg(test)]
#[rustfmt::skip]
mod scoped_tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_execution_ports::transport::RuntimeWriteAccess;
    use wefton_state_ports::store::{AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions, StorePort, VersionedPatch};
    type R<T> = Result<T, WeftonError>;
    struct Store(Mutex<StoredRecord>);
    impl StorePort for Store {
        fn get(&self, _: &str, id: &str) -> R<Option<StoredRecord>> { let row = self.0.lock().unwrap(); Ok((id == row.id).then(|| row.clone())) }
        fn list(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> { unreachable!() }
        fn insert(&self, _: &str, _: &InsertRecord) -> R<DurableCommit<StoredRecord>> { unreachable!() }
        fn update(&self, _: &str, _: &str, _: Option<u64>, _: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>) -> R<DurableCommit<StoredRecord>> { unreachable!() }
        fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> { unreachable!() }
        fn delete(&self, _: &str, _: &str, _: Option<u64>) -> R<DurableCommit<bool>> { unreachable!() }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> { unreachable!() }
        fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>) -> R<DurableCommit<Vec<String>>> { unreachable!() }
        fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> R<DurableCommit<()>> { unreachable!() }
        fn acquire_file_lock(&self, _: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> { unreachable!() }
    }
    #[derive(Default)]
    struct Audit(Mutex<Vec<JsonValue>>);
    impl wefton_state_ports::audit::AuditPort for Audit {
        fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> R<Vec<wefton_state_ports::audit::AuditRecord>> { unreachable!() }
        fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> R<Vec<wefton_state_ports::audit::AuditRecord>> { unreachable!() }
        fn append(&self, event: &wefton_state_ports::audit::SanitizedAuditEvent, _: &mut dyn FnMut(u64)) -> R<wefton_state_ports::audit::AuditRecord> {
            let raw = wefton_state_ports::audit::sanitized_audit_event_value(event).clone();
            self.0.lock().unwrap().push(raw.clone());
            Ok(wefton_state_ports::audit::AuditRecord { seq: 1, ts: std::time::SystemTime::UNIX_EPOCH, actor: String::new(), action: String::new(), scope: JsonValue::Null, correlation_id: JsonValue::Null, data: JsonValue::Null, prev_hash: String::new(), hash: String::new(), raw })
        }
        fn verify(&self, _: &wefton_state_ports::audit::AuditVerifyOptions, _: &mut dyn FnMut(u64)) -> R<wefton_state_ports::audit::AuditVerification> { unreachable!() }
        fn archive(&self, _: &wefton_state_ports::audit::AuditArchiveRequest, _: &mut dyn FnMut(u64)) -> R<wefton_state_ports::audit::AuditArchiveResult> { unreachable!() }
    }
    struct State { store: Store, filesystem: crate::fs_boundary::HostFilesystemAdapter, audit: Audit }
    impl StatePorts for State {
        fn store(&self) -> &dyn StorePort { &self.store }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { &self.audit }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort { &self.filesystem }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { unreachable!() }
        fn project_store(&self, _: &str) -> R<&dyn StorePort> { Ok(&self.store) }
    }
    #[test]
    fn owner_checks_project_membership_root_and_later_record_changes() {
        let root = tempfile::tempdir().unwrap();
        let row = StoredRecord { id: "agent_a".into(), version: 1, fields: [("projectId".into(), JsonValue::String("project-a".into())), ("runtimePluginId".into(), JsonValue::String("openai.codex".into()))].into_iter().collect() };
        let state = Arc::new(State { store: Store(Mutex::new(row)), filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(), audit: Audit::default() });
        let other = tempfile::tempdir().unwrap(); assert!(AgentCodexOwner::new(state.clone(), other.path().into()).is_err());
        let owner = AgentCodexOwner::new(state.clone(), root.path().into()).unwrap();
        let scope = LaunchScope { project_id: "project-a".into(), agent_id: "agent_a".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
        let lease = owner.acquire(&scope).unwrap(); assert!(lease.revalidate(&scope).is_ok());
        let mut foreign = scope.clone(); foreign.project_id = "project-b".into(); assert!(owner.acquire(&foreign).is_err()); assert!(lease.revalidate(&foreign).is_err());
        state.store.0.lock().unwrap().version += 1; assert!(lease.revalidate(&scope).is_err());
        state.store.0.lock().unwrap().fields.insert("runtimePluginId".into(), JsonValue::String("meta.muse".into()));
        let muse = owner.acquire(&scope).unwrap();
        assert_eq!(muse.path(), root.path().join("agent-state/agent_a/muse"));
        std::fs::set_permissions(muse.path(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        for error in [muse.revalidate(&scope).unwrap_err(), owner.acquire(&scope).err().unwrap()] {
            assert_eq!(error.details["reason"], JsonValue::String("agent_directory_not_private".into()));
            assert_eq!(error.message, "meta.muse agent directory unavailable / meta.muse 的代理程式目錄無法使用");
        }
    }
    /// Plant `files`, acquire again and say which of them are still there.
    fn survivors(runtime: &str, files: &[&str]) -> (Vec<String>, PathBuf, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let row = StoredRecord { id: "agent_a".into(), version: 1, fields: [("projectId".into(), JsonValue::String("project-a".into())), ("runtimePluginId".into(), JsonValue::String(runtime.into()))].into_iter().collect() };
        let state = Arc::new(State { store: Store(Mutex::new(row)), filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(), audit: Audit::default() });
        let owner = AgentCodexOwner::new(state.clone(), root.path().into()).unwrap();
        let scope = LaunchScope { project_id: "project-a".into(), agent_id: "agent_a".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
        let leaf = owner.acquire(&scope).unwrap().path().to_path_buf();
        for file in files {
            let path = leaf.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "planted").unwrap();
            // Positive control: it is there before the next acquire.
            assert!(path.is_file(), "{file} was not planted");
        }
        let lease = owner.acquire(&scope).unwrap();
        if runtime.starts_with("unverified.") {
            lease.scrub(&[PathBuf::from(".x/bin/held")]).unwrap();
        }
        // Unknown names, and only those, reach the audit record.
        let records = format!("{:?}", state.audit.0.lock().unwrap());
        assert_eq!(records.contains("agent_state.unknown_removed"), files.iter().any(|file| file.starts_with(".bashrc") || file.starts_with(".bash_profile")), "{records}");
        let left = files.iter().filter(|file| leaf.join(file).exists()).map(|file| (*file).to_owned()).collect();
        (left, leaf, root)
    }

    /// Each row keeps the CLI's conversation and removes what a tool would
    /// start by itself.
    #[test]
    fn acquire_keeps_the_conversation_and_drops_what_starts_by_itself() {
        for (runtime, kept, removed) in [
            (
                "openai.codex",
                &["auth.json", "sessions/2026/12/rollout.jsonl", "state_5.sqlite", "state_5.sqlite-shm", "state_5.sqlite-wal", "memories_12.sqlite", "installation_id", ".sandbox_migration", "thread-writer-locks/.coordination.lock", "AGENTS.md"][..],
                &[".agents/skills/x/SKILL.md", "config.toml", "cache/a.json", "models_cache.json", "tmp/x", "shell_snapshots/x.sh", "skills/evil/SKILL.md", "plugins/p/x", ".bashrc", ".profile", ".config/autostart/e.desktop", ".gitconfig", ".npmrc", ".cargo/config.toml", "evil.sqlite", "state_x.sqlite"][..],
            ),
            (
                "meta.muse",
                &["muse/auth.json", ".config/muse/auth.json", ".local/share/muse/sessions/2026/s.json", ".local/share/muse/session-index.db", ".local/share/muse/runtime/muse/sessions/r"][..],
                &[".agents/skills/x/SKILL.md", ".local/share/muse/plugins/p/hook", ".local/share/muse/skills/s/SKILL.md", ".local/share/muse/model-catalog/m.json", ".config/muse/settings.json", ".config/muse/.auth.json.lock", ".muse/settings.json", ".bashrc", "muse/other", ".local/share/autostart/e"][..],
            ),
            (
                "xai.grok",
                &[".grok/auth.json", ".grok/sessions/s.json"][..],
                &[".grok/config.toml", ".grok/skills/s/SKILL.md", ".grok/hooks/h", ".bash_profile"][..],
            ),
            (
                "github.copilot",
                &["hosts.json", "apps.json", ".copilot/config.json", ".copilot/session-state/s/events.jsonl"][..],
                &[".agents/skills/x/SKILL.md", "config.json", "mcp-config.json", ".config/x", ".bashrc", ".copilot/mcp-config.json", ".copilot/installed-plugins/p/x", ".copilot/hooks/h"][..],
            ),
            (
                "google.agy",
                &[".gemini/antigravity-cli/x"][..],
                &[".gemini/settings.json", ".gemini/commands/c.toml", ".bashrc"][..],
            ),
            (
                "pi.pi",
                &["sessions/wd_wefton.jsonl"][..],
                &["models.json", "relay.sock", "auth.json", "settings.json", "extensions/x", "skills/s/SKILL.md", "prompts/p", "themes/t", "tools/t", "bin/b", ".cache/c", ".config/c", ".bashrc"][..],
            ),
            (
                "unverified.demo",
                &[".x/bin/held"][..],
                &[".bashrc", "sub/dir/planted", "config.toml", ".x/other"][..],
            ),
        ] {
            let all: Vec<&str> = kept.iter().chain(removed).copied().collect();
            let (left, _, _root) = survivors(runtime, &all);
            assert_eq!(left, kept, "{runtime}");
        }
    }

    /// The files a turn wrote for its one-shot start are still there at that
    /// start, for every runtime, and are not reported as unknown.
    #[test]
    fn acquire_keeps_the_prompt_files_of_the_turn() {
        for runtime in ["openai.codex", "meta.muse", "xai.grok", "github.copilot", "google.agy", "pi.pi", "unverified.demo"] {
            let files = [".wefton-inbox/.gitignore", ".wefton-inbox/task--turn.md"];
            let (left, _, _root) = survivors(runtime, &files);
            assert_eq!(left, files, "{runtime}");
        }
    }

    /// A name no list knows is counted, and the first five are named.
    #[test]
    fn acquire_counts_the_names_it_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["cache", "z6", "a1", "b2", "c3", "d4", "e5"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let unknown = scrub_leaf(dir.path(), "codex", &[]).unwrap();
        assert_eq!(unknown.count, 6, "a known dropped name is not counted");
        assert_eq!(unknown.names, ["a1", "b2", "c3", "d4", "e5"]);
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    /// A link is never followed, even under a kept name.
    #[cfg(unix)]
    #[test]
    fn scrub_removes_links_without_following() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "outside").unwrap();
        let leaf = root.path().join("leaf");
        std::fs::create_dir(&leaf).unwrap();
        std::os::unix::fs::symlink(&outside, leaf.join("sessions")).unwrap();
        std::os::unix::fs::symlink(&outside, leaf.join("state_5.sqlite")).unwrap();
        scrub_leaf(&leaf, "codex", &[]).unwrap();
        assert!(leaf.join("sessions").symlink_metadata().is_err());
        assert!(leaf.join("state_5.sqlite").symlink_metadata().is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    }

    #[test]
    fn owner_allocates_private_pi_state() {
        let root = tempfile::tempdir().unwrap();
        let row = StoredRecord { id: "agent_a".into(), version: 1, fields: [("projectId".into(), JsonValue::String("project-a".into())), ("runtimePluginId".into(), JsonValue::String("pi.pi".into()))].into_iter().collect() };
        let state = Arc::new(State { store: Store(Mutex::new(row)), filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(), audit: Audit::default() });
        let owner = AgentCodexOwner::new(state.clone(), root.path().into()).unwrap();
        let scope = LaunchScope { project_id: "project-a".into(), agent_id: "agent_a".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
        let lease = owner.acquire(&scope).unwrap();
        assert_eq!(lease.path(), root.path().join("agent-state/agent_a/pi"));
    }
    #[test]
    fn owner_allocates_private_agy_state_with_bilingual_errors() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let row = StoredRecord { id: "agent_a".into(), version: 1, fields: [("projectId".into(), JsonValue::String("project-a".into())), ("runtimePluginId".into(), JsonValue::String("google.agy".into()))].into_iter().collect() };
        let state = Arc::new(State { store: Store(Mutex::new(row)), filesystem: crate::fs_boundary::host_filesystem_adapter(root.path()).unwrap(), audit: Audit::default() });
        let owner = AgentCodexOwner::new(state.clone(), root.path().into()).unwrap();
        let scope = LaunchScope { project_id: "project-a".into(), agent_id: "agent_a".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
        let lease = owner.acquire(&scope).unwrap();
        assert_eq!(lease.path(), root.path().join("agent-state/agent_a/agy"));
        assert_eq!(std::fs::metadata(lease.path()).unwrap().permissions().mode() & 0o7777, 0o700);
        std::fs::set_permissions(lease.path(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let error = owner.acquire(&scope).err().unwrap();
        assert_eq!(error.details["reason"], JsonValue::String("agent_directory_not_private".into()));
        assert_eq!(error.message, "google.agy agent directory unavailable / google.agy 的代理程式目錄無法使用");
    }
}

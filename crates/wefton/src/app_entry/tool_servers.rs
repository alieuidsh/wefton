//! The approved tool servers of one turn, on the host. The agent reaches them
//! only through the turn's channel; here each message is checked against the
//! approval, the server is started in its own sandbox, and the call is
//! recorded. Dropping the value ends every server.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::intake::{IntakeKind, IntakeService as _, ProjectAccess};
use wefton_foundation::core_error::JsonValue;
use wefton_host_state::scratch::Scratch;
use wefton_isolation_backends::launch_table::Launch;
use wefton_isolation_backends::linux_exec::HostMask;
use wefton_isolation_backends::tool_server::{ProjectView, ToolServerView, tool_server_args};

/// Longest line a server may send.
const MAX_LINE: usize = 200 * 1024;
/// Longest wait for one answer.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// Lines without the answer (notices) tolerated before the server is ended.
const MAX_OTHER_LINES: usize = 200;

/// One approved server, as the record says.
#[derive(Debug, Clone)]
pub struct ToolServer {
    pub name: String,
    pub program: String,
    pub digest: String,
    pub args: Vec<String>,
    pub env_names: Vec<String>,
    pub tools: Vec<String>,
    pub network: bool,
    pub project: ProjectAccess,
}

/// A private copy of the program whose digest was checked, so the file that
/// runs is the file that was compared. Its own broker folder below the
/// channel parent, holding exactly `program` plus the owner lock: the same
/// lock, the same clean-up as a channel folder, so a killed runner's copy
/// is reaped at the next start instead of staying for ever.
struct Checked {
    dir: PathBuf,
    parent: wefton_isolation_backends::worker_cli_mount::ChannelParent,
    dir_fd: std::os::fd::OwnedFd,
    /// Held from the folder's making until its removal, like the
    /// channel's: whoever takes it knows this owner is dead.
    _owner_lock: std::fs::File,
    program: PathBuf,
}

impl Checked {
    fn of(bytes: &[u8]) -> Option<Self> {
        use rustix::fs::{Mode, OFlags};
        use std::os::fd::OwnedFd;
        let id = wefton_foundation::core_ids::new_id("broker").ok()?;
        let name = wefton_foundation::core_ids::opaque_id_text(&id).to_string();
        let parent = wefton_isolation_backends::worker_cli_mount::channel_parent()?;
        let dir = parent.path().join(&name);
        rustix::fs::mkdirat(parent.fd(), name.as_str(), Mode::from_bits_truncate(0o700)).ok()?;
        let made = || {
            let dir_fd: OwnedFd = rustix::fs::openat(
                parent.fd(),
                name.as_str(),
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            let stat = rustix::fs::fstat(&dir_fd).ok()?;
            if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o777 != 0o700 {
                return None;
            }
            let owner_lock = rustix::fs::openat(
                &dir_fd,
                super::worker_cli::OWNER_LOCK,
                OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o600),
            )
            .ok()?;
            rustix::fs::flock(
                &owner_lock,
                rustix::fs::FlockOperation::NonBlockingLockExclusive,
            )
            .ok()?;
            let program_fd: OwnedFd = rustix::fs::openat(
                &dir_fd,
                "program",
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o500),
            )
            .ok()?;
            std::fs::File::from(program_fd).write_all(bytes).ok()?;
            Some((dir_fd, std::fs::File::from(owner_lock)))
        };
        let Some((dir_fd, owner_lock)) = made() else {
            // A refused copy leaves nothing: entries by handle, then it.
            if let Ok(dir_fd) = rustix::fs::openat(
                parent.fd(),
                name.as_str(),
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                super::worker_cli::remove_broker_entries(&dir_fd);
            }
            let _ =
                rustix::fs::unlinkat(parent.fd(), name.as_str(), rustix::fs::AtFlags::REMOVEDIR);
            return None;
        };
        let program = dir.join("program");
        Some(Self {
            dir,
            parent,
            dir_fd,
            _owner_lock: owner_lock,
            program,
        })
    }
}

impl Drop for Checked {
    fn drop(&mut self) {
        // While the owner lock is still held (fields drop after this).
        super::worker_cli::remove_broker_entries(&self.dir_fd);
        if let Some(name) = self.dir.file_name() {
            let _ = rustix::fs::unlinkat(self.parent.fd(), name, rustix::fs::AtFlags::REMOVEDIR);
        }
        // Best effort over the path, for a parent replaced under us.
        let _ = std::fs::remove_file(&self.program);
        let _ = std::fs::remove_file(self.dir.join(super::worker_cli::OWNER_LOCK));
        if let Some(dir) = self.program.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

struct Running {
    /// Kept until the server ends.
    _program: Checked,
    /// Values passed through `env_names`, kept redacted until the server ends.
    _secrets: Vec<wefton_foundation::redact::ScopedSecret>,
    child: wefton_process::reap::Waited,
    /// A writer of its own: a server that stops reading blocks no one else.
    input: SyncSender<String>,
    lines: Receiver<Option<String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct ToolServers {
    context: GlobalContext,
    project: String,
    agent: String,
    turn: TurnView,
    servers: Vec<ToolServer>,
    running: Mutex<BTreeMap<String, Running>>,
    /// The commit of the person's checkout, written out once for a turn that
    /// works there. After `running`: fields are dropped in this order, and
    /// the servers have to end before their folder goes.
    export: Mutex<Export>,
}

/// The export of the commit, prepared beside the worker channel: one
/// preparation per turn, asked about again and again until it is ready.
enum Export {
    /// Nothing prepared yet.
    Missing,
    /// A preparation runs beside the channel; its answer arrives here.
    Preparing(Receiver<Result<Prepared, String>>),
    /// Ready: the written-out commit with the covers the planner named
    /// over its own folder.
    Ready(Scratch, Covers),
    /// The preparation failed; the sentence the servers are refused with.
    Failed(String),
}

/// The written-out commit with the covers the planner named over it.
struct Prepared {
    export: Scratch,
    planned: Covers,
}

fn context(data_dir: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: data_dir.to_path_buf(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: std::env::consts::OS.into(),
    }
}

/// The offered servers of a project: the intake service decides which.
pub fn offered(data_dir: &Path, project: &str) -> Vec<ToolServer> {
    let listed = crate::n01_session_command::with_services(
        &context(data_dir),
        Some(project),
        |_, handles| handles.list(IntakeKind::McpServer, project),
    );
    let Ok(listed) = listed else {
        return Vec::new();
    };
    let JsonValue::Array(rows) = listed else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| match row {
            JsonValue::Object(row) => Some(row),
            _ => None,
        })
        .filter(|row| {
            row.get("offered") == Some(&JsonValue::Bool(true)) && text(row, "transport") == "stdio"
        })
        .map(|row| ToolServer {
            name: text(row, "name"),
            program: text(row, "resolvedCommand"),
            digest: text(row, "commandDigest"),
            args: strings(row, "args"),
            env_names: strings(row, "envNames"),
            tools: strings(row, "tools"),
            network: text(row, "network") == "full",
            project: ProjectAccess::parse(&text(row, "projectAccess")).unwrap_or_default(),
        })
        .collect()
}

/// The approved servers no turn is offered, as (name, transport) pairs:
/// address (http/sse) servers are stored for the record but never started
/// here, so the turn is told they exist and why they stay out.
pub fn unoffered(data_dir: &Path, project: &str) -> Vec<(String, String)> {
    let listed = crate::n01_session_command::with_services(
        &context(data_dir),
        Some(project),
        |_, handles| handles.list(IntakeKind::McpServer, project),
    );
    let Ok(listed) = listed else {
        return Vec::new();
    };
    crate::session_mcp::split_offered(&listed).1
}

fn text(row: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match row.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

/// Keep only the approved tools of a `tools/list` answer. A `tools` value
/// that is no array offers no tools rather than passing through unfiltered;
/// an error answer has no list and passes through untouched.
/// What a tool server answers is foreign text: a key in it does not reach the
/// agent. Text by text, so that the answer stays valid.
fn mask(value: &mut Value, held: &wefton_foundation::redact::HeldValueRegistry) {
    match value {
        Value::String(text) => *text = wefton_foundation::redact::scrub_secrets(text, held),
        Value::Array(items) => items.iter_mut().for_each(|item| mask(item, held)),
        Value::Object(fields) => fields.values_mut().for_each(|field| mask(field, held)),
        _ => {}
    }
}

fn filter_tools_list(server: &ToolServer, reply: &mut Value) {
    let Some(result) = reply.get_mut("result") else {
        return;
    };
    if !result.is_object() {
        return;
    }
    match result["tools"].as_array_mut() {
        Some(tools) => tools.retain(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| server.tools.iter().any(|allowed| allowed == name))
        }),
        None => result["tools"] = json!([]),
    }
}

/// The tool a message names, if any.
fn tool_of(message: &Value) -> &str {
    message["params"]["name"].as_str().unwrap_or_default()
}

/// One error answer, or empty for a notice.
fn error_reply(id: Option<&Value>, text: &str) -> Vec<u8> {
    id.map_or_else(Vec::new, |id| {
        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":text}})
            .to_string()
            .into_bytes()
    })
}

fn strings(row: &BTreeMap<String, JsonValue>, key: &str) -> Vec<String> {
    match row.get(key) {
        Some(JsonValue::Array(values)) => values
            .iter()
            .filter_map(|value| match value {
                JsonValue::String(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn refused(reason: &str, zh: &str) -> String {
    format!("tool server refused: {reason} / 工具伺服器被拒絕：{zh}")
}

/// Seal the server's bubblewrap command: a systemd scope with the fixed
/// tool budget around the already-sealed command. The caller attaches
/// stdio after the wrap and keeps the seal alive until the spawn.
/// No scope or no filter, no server.
#[cfg(target_os = "linux")]
fn seal_tool_command(
    sealed: &wefton_isolation_backends::sealed_command::SealedCommand,
) -> std::io::Result<Command> {
    use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits};
    let scope = Scope::detect(ScopeLimits::tool(), Duration::from_secs(30))?;
    if !sealed.is_sealed() {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
    }
    Ok(scope.wrap_sealed_command(sealed))
}

/// The approved program's bytes, read with the same bound as at the
/// approval: anything larger is refused, never loaded into this host.
fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    read_capped(path, wefton_foundation::program_digest::MAX_PROGRAM_BYTES)
}

fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path)
        .map_err(|_| refused("the approved program is gone", "找不到已核准的程式"))?;
    if file
        .metadata()
        .map(|meta| meta.len() > max)
        .unwrap_or(false)
    {
        return Err(refused(
            "the program is larger than the approval allows",
            "程式大小超過核准的上限",
        ));
    }
    let mut capped = file.take(max.saturating_add(1));
    let mut bytes = Vec::new();
    capped.read_to_end(&mut bytes).map_err(|_| {
        refused(
            "the approved program cannot be read",
            "無法讀取已核准的程式",
        )
    })?;
    if bytes.len() as u64 > max {
        return Err(refused(
            "the program is larger than the approval allows",
            "程式大小超過核准的上限",
        ));
    }
    Ok(bytes)
}

/// Covered paths, each with whether it is a folder.
type Covers = Vec<(PathBuf, bool)>;

/// What the launch of a turn covers in the turn's own view: made once, by
/// that launch, and empty until then.
#[derive(Clone, Default)]
pub struct TurnCovers(Arc<Mutex<Option<Covers>>>);

impl TurnCovers {
    pub fn set(&self, masks: &[HostMask]) {
        let covers = masks
            .iter()
            .filter(|mask| mask.from.is_none())
            .map(|mask| (mask.path.clone(), mask.directory))
            .collect();
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(covers);
    }

    /// The covers below `folder`, by their path in it. `None` when the launch
    /// has made none yet, or could not look through the folder and covers it
    /// whole.
    fn below(&self, folder: &Path) -> Option<Covers> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let held = held.as_ref()?;
        if held.iter().any(|(path, _)| path == folder) {
            return None;
        }
        Some(
            held.iter()
                .filter_map(|(path, dir)| Some((path.strip_prefix(folder).ok()?.into(), *dir)))
                .collect(),
        )
    }
}

/// The turn that the servers serve, as its launch policy says.
pub struct TurnView {
    /// Where the turn works.
    pub folder: Option<PathBuf>,
    /// The turn itself may write there.
    pub writable: bool,
    pub network: bool,
    pub covers: TurnCovers,
}

/// Covers without those that lie below another one.
fn outermost(mut covers: Covers) -> Covers {
    covers.sort();
    covers.dedup_by(|next, kept| next.0.starts_with(&kept.0));
    covers
}

/// The first cover that cannot be worked out over the mounted folder.
enum CoverFault {
    /// A link: no kind covers it.
    Link,
    /// Gone, or changed where it must not.
    Changed,
}

/// `named` covers plus the `also` names, worked out over `folder` — the
/// folder that is really mounted, never another one. Kinds are read here:
/// over the written-out commit a kind that differs is covered as it is;
/// with `strict` (the live worktree) it refuses instead, because the file
/// the turn does not show lies somewhere else now. What the commit never
/// held (`also` and gone) needs no cover; a link refuses either way, and
/// nothing is ever dropped in silence.
fn mounted(
    folder: &Path,
    named: &[(PathBuf, bool)],
    also: &[(PathBuf, bool)],
    strict: bool,
) -> Result<Covers, CoverFault> {
    let mut covered = Covers::new();
    for (lax, list) in [(false, named), (true, also)] {
        for (path, dir) in list {
            match folder.join(path).symlink_metadata() {
                Ok(meta) if meta.is_symlink() => return Err(CoverFault::Link),
                Ok(meta) if !strict || meta.is_dir() == *dir => {
                    covered.push((path.clone(), meta.is_dir()));
                }
                Ok(_) => return Err(CoverFault::Changed),
                Err(error) if lax && error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(CoverFault::Changed),
            }
        }
    }
    Ok(covered)
}

/// The answer while the export is being prepared beside the channel.
fn preparing() -> String {
    refused(
        "the project's files are being prepared, ask again in a moment",
        "正在準備專案檔案，請稍後再試",
    )
}

/// Write the export out and ask the planner about its own folder, once
/// per turn. `Err` is the reason the servers are refused with.
// gitrepo-reviewed: prepare_export
fn prepare_export(
    data: &Path,
    project: &str,
    agent: &str,
    folder: &Path,
) -> Result<Prepared, String> {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // A space of its own: the disk budget of the agent does not pay for it.
        let space = format!("tool-servers/{agent}");
        let export = wefton_host_state::scratch::create(data, project, &space).map_err(|_| {
            refused(
                "there is no folder for the project's files",
                "沒有可放置專案檔案的資料夾",
            )
        })?;
        let context = context(data);
        crate::n01_session_command::with_services(&context, Some(project), |set, _| {
            let (state, _) = crate::n01_session_command::inputs_of(set)?;
            let whose = wefton_foundation::git_repo::GitRepo::person_argument(folder);
            wefton_review::review_copy::archive_copy::export_head(
                state.state.filesystem(),
                &wefton_process::worktree_git::GitRunAdapter,
                data,
                folder,
                export.path(),
                &whose,
            )
        })
        .map_err(|error| {
            let reason = refused(
                "the project's commit cannot be written out",
                "無法匯出專案的提交內容",
            );
            format!("{reason} ({})", neutral_copy(error.message))
        })?;
        let planned = planned_covers(data, export.path())?;
        Ok(Prepared { export, planned })
    }));
    match outcome {
        Ok(ready) => ready,
        Err(_) => Err(refused(
            "the project's files cannot be prepared",
            "無法準備專案檔案",
        )),
    }
}

/// What the red-list planner names over `folder` — the folder that is
/// really mounted, never another one — by relative path. The turn's own
/// launch planned over the person's checkout; the export holds the
/// commit, where a protected file may stand that the checkout deleted,
/// or with another kind. `Err` is the reason the servers are refused with.
#[cfg(target_os = "linux")]
fn planned_covers(data: &Path, folder: &Path) -> Result<Covers, String> {
    let unknown = || {
        refused(
            "the protected files of the project's copy cannot be listed",
            "無法列出專案副本中受保護的檔案",
        )
    };
    let homes = wefton_isolation_backends::host_inventory::HostInventoryOwner::system()
        .snapshot()
        .map(|inventory| inventory.user_homes)
        .map_err(|_| unknown())?;
    // The planner names canonical paths; strip the same spelling.
    let folder = folder.canonicalize().map_err(|_| unknown())?;
    let mut planned = Covers::new();
    let masks = wefton_isolation_backends::host_inventory::covers_below(&homes, data, &folder)
        .map_err(|_| unknown())?;
    for mask in masks {
        let Ok(relative) = mask.path.strip_prefix(&folder) else {
            return Err(unknown());
        };
        if relative.as_os_str().is_empty() {
            // The folder as a whole, like a turn the launch could not
            // look through: the server does not start.
            return Err(unknown());
        }
        planned.push((relative.to_path_buf(), mask.directory));
    }
    Ok(planned)
}

/// Off Linux there is no red list on this path: the turn's own names are
/// all there is (a tool server never starts there anyway).
#[cfg(not(target_os = "linux"))]
fn planned_covers(_data: &Path, _folder: &Path) -> Result<Covers, String> {
    Ok(Vec::new())
}

/// The shared writer words its errors for a review; a tool server's copy
/// is no review.
fn neutral_copy(message: String) -> String {
    message
        .replace("Review copy", "The copy")
        .replace("審查副本", "副本")
}

impl ToolServers {
    /// `None` when the project has no offered server.
    pub fn open(data_dir: &Path, project: &str, agent: &str, turn: TurnView) -> Option<Self> {
        let servers = offered(data_dir, project);
        if servers.is_empty() {
            return None;
        }
        Some(Self {
            context: context(data_dir),
            project: project.into(),
            agent: agent.into(),
            turn,
            servers,
            running: Mutex::new(BTreeMap::new()),
            export: Mutex::new(Export::Missing),
        })
    }

    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.servers
            .iter()
            .map(|server| server.name.clone())
            .collect()
    }

    /// The project as the turn has it: its own worktree, or an export of the
    /// commit when the turn works in the person's checkout. The files the
    /// turn does not show are covered here too, from the turn's own list.
    fn project_view(&self, writable: bool) -> Result<ProjectView, String> {
        let gone = || refused("the turn has no project folder", "本回合沒有專案資料夾");
        let folder = self.turn.folder.as_ref().ok_or_else(gone)?;
        let covers = self.turn.covers.below(folder).ok_or_else(|| {
            refused(
                "what the turn may see is not known",
                "無法確認本回合可見的範圍",
            )
        })?;
        let data = &self.context.data_dir;
        let own = [
            wefton_foundation::core_path_key::writer_worktree_root(data, &self.project),
            wefton_foundation::core_path_key::legacy_writer_worktree_root(data, &self.project),
        ]
        .iter()
        .any(|root| folder.parent() == Some(root));
        if !own {
            if writable {
                return Err(refused(
                    "it writes, and this turn has no worktree of its own",
                    "伺服器需要寫入，但本回合沒有專屬工作樹",
                ));
            }
            if std::env::home_dir().is_some_and(|home| home.starts_with(folder)) {
                return Err(refused(
                    "the project folder holds the home folder",
                    "專案資料夾包含家目錄",
                ));
            }
            let (folder, planned) = self.exported(folder)?;
            // The commit is not the checkout: the planner was asked about
            // the export's own folder, and the turn's names hold for what
            // the commit has too, each by the kind it has here.
            let covered =
                mounted(&folder, &planned, &covers, false).map_err(|fault| match fault {
                    CoverFault::Link => refused(
                        "a protected file of the project's copy is a link",
                        "專案副本中受保護的檔案是連結",
                    ),
                    CoverFault::Changed => refused(
                        "a protected file of the project's copy changed while it was prepared",
                        "專案副本中受保護的檔案在準備期間已變更",
                    ),
                })?;
            return Ok(ProjectView {
                folder,
                writable: false,
                covered: outermost(covered),
            });
        }
        if folder
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_symlink())
        {
            return Err(refused(
                "the worktree folder is a link",
                "工作樹資料夾是連結",
            ));
        }
        if writable && !self.turn.writable {
            return Err(refused(
                "it writes, and this turn only reads",
                "伺服器需要寫入，但本回合僅能讀取",
            ));
        }
        // The agent cannot remove what its own sandbox covers: one that is
        // gone lies somewhere else now, without its cover.
        let mut covered = mounted(folder, &covers, &[], true).map_err(|_| {
            refused(
                "a protected file of the worktree has moved",
                "工作樹中受保護的檔案已移動",
            )
        })?;
        let git = PathBuf::from(".git");
        match folder.join(&git).symlink_metadata() {
            Ok(meta) if meta.is_symlink() => {
                return Err(refused(
                    "the git data of the worktree is a link",
                    "工作樹的 Git 資料是連結",
                ));
            }
            Ok(meta) => covered.push((git, meta.is_dir())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(gone()),
        }
        Ok(ProjectView {
            folder: folder.clone(),
            writable,
            covered: outermost(covered),
        })
    }

    /// The commit of the person's checkout `folder`, written out for this
    /// turn at its first use, beside the worker channel: the first call
    /// answers at once that it is being prepared.
    fn exported(&self, folder: &Path) -> Result<(PathBuf, Covers), String> {
        let mut held = self.export.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = std::mem::replace(&mut *held, Export::Missing);
        loop {
            match state {
                Export::Ready(export, planned) => {
                    let out = (export.path().to_path_buf(), planned.clone());
                    *held = Export::Ready(export, planned);
                    return Ok(out);
                }
                Export::Failed(reason) => {
                    *held = Export::Failed(reason.clone());
                    return Err(reason);
                }
                Export::Preparing(receiver) => match receiver.try_recv() {
                    Ok(Ok(prepared)) => {
                        let out = (
                            prepared.export.path().to_path_buf(),
                            prepared.planned.clone(),
                        );
                        *held = Export::Ready(prepared.export, prepared.planned);
                        return Ok(out);
                    }
                    Ok(Err(reason)) => {
                        *held = Export::Failed(reason.clone());
                        return Err(reason);
                    }
                    Err(TryRecvError::Empty) => {
                        *held = Export::Preparing(receiver);
                        return Err(preparing());
                    }
                    // The preparation died without its answer: run it again.
                    Err(TryRecvError::Disconnected) => state = Export::Missing,
                },
                Export::Missing => {
                    let (send, receiver) = std::sync::mpsc::channel();
                    let data = self.context.data_dir.clone();
                    let project = self.project.clone();
                    let agent = self.agent.clone();
                    let folder = folder.to_path_buf();
                    std::thread::Builder::new()
                        .name("tool-server-export".into())
                        .spawn(move || {
                            let prepared = prepare_export(&data, &project, &agent, &folder);
                            let _ = send.send(prepared);
                        })
                        .map_err(|_| {
                            refused("the project's files cannot be prepared", "無法準備專案檔案")
                        })?;
                    *held = Export::Preparing(receiver);
                    return Err(preparing());
                }
            }
        }
    }

    fn start(&self, server: &ToolServer) -> Result<Running, String> {
        let bytes = read_bounded(Path::new(&server.program))?;
        if wefton_foundation::sha256_hex(&bytes) != server.digest {
            return Err(refused(
                "the program changed after it was approved",
                "程式在核准後已變更",
            ));
        }
        // Under WSL a Windows program would run on the Windows side, outside
        // every limit of this sandbox.
        if bytes.starts_with(b"MZ") && wefton_isolation_backends::wsl::windows_interop_active() {
            return Err(refused(
                "a Windows program cannot be a tool server here",
                "此處無法使用 Windows 程式作為工具伺服器",
            ));
        }
        let program = PathBuf::from(&server.program);
        // A program in the home folder is allowed: only that one file is
        // bound into the sandbox, its parents created empty, so the home
        // itself stays invisible.
        // Secrets or the project, never both: the one refusal the propose
        // and the approve call too, before any secret is read or any
        // project is prepared. Only a server approved before the rule
        // still holds both, so it is not started, with the command that
        // retires it.
        if let Err(reason) = wefton_foundation::program_digest::refuse_secret_with_project(
            !server.env_names.is_empty(),
            server.project != ProjectAccess::None,
        ) {
            let revoke =
                wefton_foundation::next_command::PrintedCommand::wefton(&["mcp-server", "revoke"])
                    .raw("<id>")
                    .flag_raw("principal", "human:<name>")
                    .to_string();
            let list =
                wefton_foundation::next_command::PrintedCommand::wefton(&["mcp-server", "list"])
                    .flag("project", &self.project)
                    .to_string();
            return Err(refused(
                &format!(
                    "{} was approved with secrets and project access together, which is refused now; {reason}; retire it with `{revoke}` (find its id with `{list}`) and propose it again with only one",
                    server.name
                ),
                &format!(
                    "{} 同時獲准使用機密資料與存取專案，現在只能擇一。請先用 `{list}` 查詢識別碼，再以 `{revoke}` 撤銷核准，然後只申請其中一項。",
                    server.name
                ),
            ));
        }
        let mut env = vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("HOME".to_owned(), "/tmp/home".to_owned()),
        ];
        let mut secrets = Vec::new();
        for name in &server.env_names {
            let value = std::env::var(name).map_err(|_| {
                refused(
                    &format!("the variable {name} is not set"),
                    &format!("未設定變數 {name}"),
                )
            })?;
            if let Some(guard) = wefton_foundation::redact::remember_scoped_secret(&value) {
                secrets.push(guard);
            }
            env.push((name.clone(), value));
        }
        let project = match server.project {
            ProjectAccess::None => None,
            access => Some(self.project_view(access == ProjectAccess::Write)?),
        };
        let copy = Checked::of(&bytes)
            .ok_or_else(|| refused("its program cannot be prepared", "無法準備伺服器程式"))?;
        let network = server.network && self.turn.network;
        let args = tool_server_args(&ToolServerView {
            program: copy.program.clone(),
            program_at: program,
            args: server.args.clone(),
            network,
            project,
        })
        .map_err(|reason| {
            refused(
                reason,
                match reason {
                    "a path cannot be named" => "無法表示路徑",
                    "shared_network_helper_unusable" => "共用網路輔助程式無法使用",
                    _ => "無法準備啟動參數",
                },
            )
        })?;
        Launch::tool_server()
            .admit(&args)
            .map_err(|_| refused("the launch is not allowed", "不允許啟動"))?;
        let mut child = wefton_foundation::spawn_gate::exclusive(|| {
            let mut sealed = wefton_isolation_backends::sealed_command::SealedCommand::bwrap(
                "/usr/bin/bwrap",
                network,
            );
            sealed.args(&args).env_clear().envs(env);
            // A tool server is a long-lived sandbox: it starts in a scope
            // with the fixed tool budget and the product syscall filter.
            // No scope or no filter, no server. The wrap drops stdio, so
            // the pipes attach after it; the seal stays alive until the
            // spawn below.
            #[cfg(target_os = "linux")]
            let mut command = seal_tool_command(&sealed)?;
            #[cfg(not(target_os = "linux"))]
            let mut command = sealed.into_plain();
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            wefton_process::reap::Waited::spawn(&mut command)
        })
        .map_err(|_| refused("its sandbox cannot start", "無法啟動伺服器的沙盒"))?;
        let (Some(mut pipe), Some(output)) = (child.take_stdin(), child.take_stdout()) else {
            let _ = child.kill();
            return Err(refused("its sandbox cannot start", "無法啟動伺服器的沙盒"));
        };
        let (input, outgoing) = sync_channel::<String>(16);
        std::thread::spawn(move || {
            for line in outgoing {
                if pipe.write_all(line.as_bytes()).is_err() {
                    break;
                }
            }
        });
        let (send, lines) = sync_channel(16);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = Vec::new();
                let read = (&mut reader)
                    .take(MAX_LINE as u64 + 1)
                    .read_until(b'\n', &mut line);
                let text = match read {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.len() > MAX_LINE => None,
                    Ok(_) => String::from_utf8(line).ok(),
                };
                let stop = text.is_none();
                if send.send(text).is_err() || stop {
                    break;
                }
            }
        });
        Ok(Running {
            _program: copy,
            _secrets: secrets,
            child,
            input,
            lines,
        })
    }

    /// Pass one message on and wait for its answer. `Ok(None)` for a notice.
    fn exchange(&self, server: &ToolServer, message: &Value) -> Result<Option<Value>, String> {
        let mut running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !running.contains_key(&server.name) {
            running.insert(server.name.clone(), self.start(server)?);
        }
        let outcome = (|| {
            let server = running
                .get_mut(&server.name)
                .ok_or(("it ended", "伺服器已結束"))?;
            server
                .input
                .try_send(format!("{message}\n"))
                .map_err(|_| ("it stopped reading", "伺服器已停止讀取"))?;
            let Some(id) = message.get("id") else {
                return Ok(None);
            };
            let deadline = Instant::now() + ANSWER_WAIT;
            for _ in 0..MAX_OTHER_LINES {
                let wait = deadline.saturating_duration_since(Instant::now());
                let line = server
                    .lines
                    .recv_timeout(wait)
                    .map_err(|_| ("it did not answer", "伺服器未回應"))?
                    .ok_or(("its answer is too large or not text", "回應過大或並非文字"))?;
                let reply: Value = serde_json::from_str(line.trim())
                    .map_err(|_| ("its answer is not JSON", "回應並非 JSON"))?;
                if reply.get("method").is_none() && reply.get("id") == Some(id) {
                    return Ok(Some(reply));
                }
            }
            Err((
                "it sends notices without answering",
                "伺服器只傳送通知，未回應請求",
            ))
        })();
        outcome.map_err(|(en, zh)| {
            running.remove(&server.name);
            refused(en, zh)
        })
    }

    fn record(&self, server: &str, tool: &str, outcome: &str) -> Result<(), String> {
        let object = |pairs: &[(&str, &str)]| {
            JsonValue::Object(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), JsonValue::String((*v).to_owned())))
                    .collect(),
            )
        };
        let tool: String = tool.chars().take(128).collect();
        // Unknown names come from the guest, so they are bounded like tools.
        let server: String = server.chars().take(128).collect();
        crate::n01_session_command::with_services(&self.context, Some(&self.project), |set, _| {
            let event = wefton_state_ports::audit::sanitize_audit_event(
                &format!("agent:{}", self.agent),
                "mcp.tool_call",
                &object(&[("projectId", &self.project)]),
                &JsonValue::Null,
                &object(&[("server", &server), ("tool", &tool), ("outcome", outcome)]),
                &wefton_foundation::redact::held_value_registry(),
            )?;
            let (state, _) = crate::n01_session_command::inputs_of(set)?;
            state.state.audit().append(&event, &mut |_| {})?;
            Ok(())
        })
        .map(|_| ())
        .map_err(|_| refused("the call cannot be recorded", "無法記錄此次呼叫"))
    }

    /// Refuse one tool message when the turn holds no servers, in the answer
    /// shape a server would use: an empty reply would swallow the message.
    pub fn refuse_without_servers(line: &str) -> Vec<u8> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        error_reply(
            message.get("id"),
            &refused("this turn has no tool servers", "本回合沒有工具伺服器"),
        )
    }

    /// One message of the agent's tool protocol for `name`. The answer is one
    /// JSON line, or empty for a notice.
    pub fn handle(&self, name: &str, line: &str) -> Vec<u8> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        let id = message.get("id");
        let error = |text: &str| error_reply(id, text);
        let Some(server) = self.servers.iter().find(|server| server.name == name) else {
            let _ = self.record(name, tool_of(&message), "refused");
            return error(&refused("it is not approved", "此伺服器未獲核准"));
        };
        let method = message["method"].as_str().unwrap_or_default();
        let tool = tool_of(&message);
        match method {
            "initialize"
            | "ping"
            | "tools/list"
            | "notifications/initialized"
            | "notifications/cancelled" => {}
            "tools/call" => {
                if !server.tools.iter().any(|allowed| allowed == tool) {
                    // The call is refused either way; nothing the record says
                    // changes that.
                    let _ = self.record(name, tool, "refused");
                    return error(&refused(
                        "the tool is not on the approved list",
                        "此工具不在核准清單中",
                    ));
                }
            }
            _ => {
                let _ = self.record(name, tool, "refused");
                return error(&refused("only tools are offered", "僅提供工具功能"));
            }
        }
        let reply = self.exchange(server, &message);
        if method == "tools/call" {
            let outcome = match &reply {
                Ok(Some(reply))
                    if reply.get("error").is_none() && reply["result"]["isError"] != true =>
                {
                    "ok"
                }
                _ => "failed",
            };
            // The call settles only with its record: without it the answer
            // is refused instead of served.
            if self.record(name, tool, outcome).is_err() {
                return error(&refused("the call cannot be recorded", "無法記錄此次呼叫"));
            }
        }
        match reply {
            Ok(Some(mut reply)) => {
                if method == "tools/list" {
                    filter_tools_list(server, &mut reply);
                }
                if method == "initialize"
                    && let Some(capabilities) = reply["result"]["capabilities"].as_object_mut()
                {
                    capabilities.retain(|key, _| key == "tools");
                }
                mask(
                    &mut reply,
                    &wefton_foundation::redact::held_value_registry(),
                );
                reply.to_string().into_bytes()
            }
            Ok(None) => Vec::new(),
            Err(text) => error(&text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checked copy owns a broker folder (`program` plus the owner
    /// lock): the lock is held while it lives, and the drop takes the
    /// whole folder.
    #[test]
    fn checked_copy_holds_its_lock_and_drop_takes_the_folder() {
        let copy = Checked::of(b"tool-bytes").expect("a copy is made");
        assert_eq!(
            std::fs::read(&copy.program).unwrap(),
            b"tool-bytes",
            "the file that runs is the file that was compared"
        );
        let dir = copy.dir.clone();
        assert!(dir.join(crate::app_entry::worker_cli::OWNER_LOCK).exists());
        // The lock is held: another open of it cannot take it.
        let probe =
            std::fs::File::open(dir.join(crate::app_entry::worker_cli::OWNER_LOCK)).unwrap();
        assert!(
            rustix::fs::flock(&probe, rustix::fs::FlockOperation::NonBlockingLockExclusive,)
                .is_err(),
            "a live copy's lock stays busy"
        );
        drop(copy);
        assert!(!dir.exists(), "the drop takes the whole folder");
    }

    #[test]
    fn a_key_in_an_answer_is_masked_and_the_answer_stays_whole() {
        let key = "sk-AbCdEfGh12345678";
        let mut reply = serde_json::json!({"id": 7, "result": {"content": [
            {"type": "text", "text": format!("the \"key\" is {key}, line two\n")},
            {"type": "text", "text": "plain words"},
        ]}});
        mask(
            &mut reply,
            &wefton_foundation::redact::held_value_registry(),
        );
        let told = reply.to_string();
        assert!(!told.contains(key), "{told}");
        let content = &reply["result"]["content"];
        assert!(
            content[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("the \"key\" is ")
        );
        assert_eq!(content[1]["text"], "plain words");
        assert_eq!(reply["id"], 7);
    }

    #[test]
    fn a_program_beyond_the_cap_is_refused_and_a_small_one_reads() {
        let dir = tempfile::tempdir().expect("scratch dir");
        let program = dir.path().join("tool");
        std::fs::write(&program, b"0123456789").expect("scratch program");
        let error = read_capped(&program, 4).expect_err("over the cap refuses");
        assert!(error.contains("larger than the approval allows"), "{error}");
        assert_eq!(read_capped(&program, 10).unwrap(), b"0123456789");
        assert!(read_capped(&dir.path().join("missing"), 10).is_err());
    }

    #[test]
    fn a_tools_list_that_is_no_array_offers_no_tools() {
        let server = ToolServer {
            name: "closed".into(),
            program: "/srv/tool".into(),
            digest: String::new(),
            args: Vec::new(),
            env_names: Vec::new(),
            tools: vec!["read".into()],
            network: false,
            project: ProjectAccess::None,
        };
        let mut shaped: Value =
            serde_json::from_str(r#"{"tools":[{"name":"read"},{"name":"delete"}]}"#).unwrap();
        let mut answer = json!({"jsonrpc": "2.0", "id": 2, "result": shaped});
        filter_tools_list(&server, &mut answer);
        assert_eq!(
            answer["result"]["tools"],
            json!([{"name": "read"}]),
            "{answer}"
        );
        shaped = serde_json::from_str(r#"{"no": "array"}"#).unwrap();
        answer = json!({"jsonrpc": "2.0", "id": 2, "result": {"tools": shaped}});
        filter_tools_list(&server, &mut answer);
        assert_eq!(answer["result"]["tools"], json!([]), "{answer}");
        answer = json!({"jsonrpc": "2.0", "id": 2, "result": {}});
        filter_tools_list(&server, &mut answer);
        assert_eq!(answer["result"]["tools"], json!([]), "{answer}");
        answer = json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000}});
        filter_tools_list(&server, &mut answer);
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000}}),
            "{answer}"
        );
    }

    #[test]
    fn a_turn_without_servers_refuses_instead_of_swallowing() {
        let reply = ToolServers::refuse_without_servers(
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"read"}}"#,
        );
        let reply = String::from_utf8(reply).unwrap();
        assert!(reply.contains(r#""id":7"#), "{reply}");
        assert!(reply.contains("has no tool servers"), "{reply}");
        assert!(
            reply.contains("工具伺服器被拒絕：本回合沒有工具伺服器"),
            "{reply}"
        );
        assert!(
            ToolServers::refuse_without_servers(
                r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"read"}}"#
            )
            .is_empty()
        );
        assert!(ToolServers::refuse_without_servers("not json").is_empty());
    }

    #[test]
    fn preparing_tells_both_readers_to_retry() {
        let reply = preparing();
        assert!(reply.contains("ask again in a moment"));
        assert!(reply.contains("正在準備專案檔案，請稍後再試"));
    }

    #[test]
    fn an_export_error_names_no_review() {
        let told = neutral_copy(
            "Review copy git rev-parse failed with exit 128 / 審查副本 git rev-parse 失敗，結束碼 128"
                .into(),
        );
        assert!(!told.contains("Review copy"), "{told}");
        assert!(!told.contains("審查副本"), "{told}");
        assert!(told.contains("The copy git rev-parse failed"), "{told}");
        assert!(told.contains("副本 git rev-parse 失敗"), "{told}");
    }

    #[test]
    fn start_and_approval_share_one_program_bound() {
        assert_eq!(
            wefton_foundation::program_digest::MAX_PROGRAM_BYTES,
            512 * 1024 * 1024
        );
    }

    /// Both halves together are refused by the real start, not the helper
    /// alone: the program is read and pinned, then the shared refusal
    /// fires before any secret is read, any project is prepared, or
    /// anything spawns — whatever the program and its arguments are. The
    /// notice carries the command that retires the old approval.
    #[test]
    fn a_server_with_secrets_and_project_is_refused_at_the_start() {
        let dir = tempfile::tempdir().expect("scratch dir");
        // A program file with its matching digest, and a project view of
        // the turn's own worktree.
        let program = dir.path().join("tool");
        std::fs::write(&program, b"#!/bin/sh\nexit 0\n").expect("program");
        let digest =
            wefton_foundation::sha256_hex(&std::fs::read(&program).expect("program bytes"));
        let data = dir.path().join("data");
        let folder =
            wefton_foundation::core_path_key::writer_worktree_root(&data, "demo").join("w");
        let covers = TurnCovers::default();
        covers.set(&[]);
        let servers = ToolServers {
            context: GlobalContext {
                data_dir: data,
                data_source: "test".to_string(),
                actor: None,
                project: None,
                json_output: false,
                platform: "linux".to_string(),
            },
            project: "demo".to_string(),
            agent: "agent:test".to_string(),
            turn: TurnView {
                folder: Some(folder),
                writable: false,
                network: false,
                covers,
            },
            servers: Vec::new(),
            running: Mutex::new(BTreeMap::new()),
            export: Mutex::new(Export::Missing),
        };
        let server = |env_names: &[&str], project: ProjectAccess| ToolServer {
            name: "old".to_string(),
            program: program.to_str().unwrap().to_string(),
            digest: digest.clone(),
            args: vec!["/work/x.py".to_string()],
            env_names: env_names.iter().map(|name| (*name).to_string()).collect(),
            tools: Vec::new(),
            network: false,
            project,
        };
        for (env_names, project) in [
            (
                &["MISSING_VARIABLE_FOR_A_REFUSED_SERVER"][..],
                ProjectAccess::Read,
            ),
            (
                &["MISSING_VARIABLE_FOR_A_REFUSED_SERVER"][..],
                ProjectAccess::Write,
            ),
        ] {
            let Err(refused) = servers.start(&server(env_names, project)) else {
                panic!("{env_names:?} {project:?}: a both-halves server started");
            };
            assert!(refused.contains("never both"), "{refused}");
            assert!(refused.contains("mcp-server revoke"), "{refused}");
            assert!(refused.contains("mcp-server list"), "{refused}");
            assert!(refused.contains("demo"), "{refused}");
        }
    }
}

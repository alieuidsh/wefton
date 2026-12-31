//! One row per way the product starts a sandbox: which role binding,
//! which endpoint, which mounts.
//!
//! Every function that starts a sandbox takes a [`Launch`], and only
//! this table makes one, so a path without a row does not compile. The
//! turn's channel (socket and helper) reaches a guest only through a
//! [`Launch`] whose row holds an endpoint for its role; any other mount
//! at the channel's paths is refused before bubblewrap starts.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// The guest folder of the turn's channel.
const CHANNEL_DIR: &str = "/run/wefton-worker";
const REFUSED: &str = "launch_table_endpoint_refused";

/// Every way the product starts a sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchPath {
    /// Production agent sandboxes (`linux_exec`).
    LinuxAgent,
    /// Browser sandboxes (`browser_session`).
    Browser,
    /// Outer-visibility probe (`sandbox_canary`).
    Canary,
    /// Code-index parser child (`parser_child`).
    ParserChild,
    /// Usage query (`linux_bubblewrap::run_bubblewrap_usage_query`).
    UsageQuery,
    /// Isolated runtime launches (`runtime_isolated`).
    RuntimeIsolated,
    /// Tier2 process port (`tier2_runtime::BwrapProcessPort`).
    Tier2Process,
    /// Launch check (`check_launch_linux::run_check`).
    CheckLaunch,
    /// Windows agent sandboxes (`win_launch::spawn_mxc`).
    WinAgent,
    /// An approved third-party tool server, beside the agent.
    ToolServer,
}

/// How the host binds the role on a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleBinding {
    /// The launch policy role word (`request.policy.role`).
    LaunchPolicy,
    /// No role: the guest runs a fixed binary or protocol.
    None,
}

/// Which endpoint the turn holds on a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// The turn's own channel endpoint, for the roles named by
    /// [`endpoint_for`].
    TurnChannel,
    /// No endpoint: no channel socket is mounted.
    None,
}

/// One launch-table row. `mounts` summarizes the guest-visible mounts
/// for review; the exact flags live at each site and the launch-table
/// tests pin the guest-visible claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchRow {
    pub path: LaunchPath,
    pub role_binding: RoleBinding,
    pub endpoint: Endpoint,
    pub mounts: &'static str,
}

/// The row for a launch path. The match is exhaustive on purpose: a
/// new [`LaunchPath`] variant without a row fails to compile.
pub fn row(path: LaunchPath) -> LaunchRow {
    match path {
        LaunchPath::LinuxAgent => LaunchRow {
            path,
            role_binding: RoleBinding::LaunchPolicy,
            endpoint: Endpoint::TurnChannel,
            mounts: "/work project tree (dispatcher: dispatch pack only), /host read-only with masks (dispatcher: none), per-turn channel socket for channeled roles, code index for indexed roles, no product data folder, no other role's endpoint",
        },
        LaunchPath::Browser => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "browser space, system directories, the browser's own socket directory; no host view, no channel",
        },
        LaunchPath::Canary => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "minimal probe root; no channel, no index, no work",
        },
        LaunchPath::ParserChild => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "parser binary plus system libraries; no channel, no work, no data",
        },
        LaunchPath::UsageQuery => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "usage-source binary in pid/ipc/uts namespaces; no channel, no wefton mounts",
        },
        LaunchPath::RuntimeIsolated => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "isolated runtime with its own /tmp; no channel, no wefton mounts",
        },
        LaunchPath::Tier2Process => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "guest executable plus mosaic work dir; no channel, no wefton mounts",
        },
        LaunchPath::CheckLaunch => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "launch-check root with work bind; no channel, no wefton mounts",
        },
        LaunchPath::ToolServer => LaunchRow {
            path,
            role_binding: RoleBinding::None,
            endpoint: Endpoint::None,
            mounts: "system directories, the approved program, an empty tmp; the turn's worktree or an export of the commit and the network only when approved; no channel, no home, no data folder, no sign-ins",
        },
        LaunchPath::WinAgent => LaunchRow {
            path,
            role_binding: RoleBinding::LaunchPolicy,
            endpoint: Endpoint::TurnChannel,
            mounts: "agent space with ACLs; named-pipe endpoint for worker/engineer turns only",
        },
    }
}

/// Whether `role` holds the turn's own endpoint on `path`. The
/// launcher consults this when opening the endpoint; anything else
/// launches without one. Unknown role words hold no endpoint (fail
/// closed).
pub fn endpoint_for(path: LaunchPath, role: &str) -> bool {
    matches!(
        (path, role),
        (
            LaunchPath::LinuxAgent,
            "worker" | "engineer" | "reviewer" | "researcher" | "dispatcher" | "integrator"
        ) | (LaunchPath::WinAgent, "worker" | "engineer")
    )
}

/// Whether `role` gets the code index mount on `path`. Only the Linux
/// agent path mounts an index, and never for the dispatcher (its view
/// stays its pack) or unknown roles.
pub fn index_for(path: LaunchPath, role: &str) -> bool {
    matches!(path, LaunchPath::LinuxAgent)
        && matches!(
            role,
            "worker" | "engineer" | "reviewer" | "researcher" | "integrator"
        )
}

/// One sandbox start: the row it comes from and, on a path that holds an
/// endpoint, the channel mounts that row added. The fields are private,
/// so the constructors below are the only way to make one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    path: LaunchPath,
    endpoint: bool,
    channel: Vec<String>,
}

impl Launch {
    fn of(path: LaunchPath, role: &str) -> Self {
        Self {
            path,
            endpoint: row(path).endpoint == Endpoint::TurnChannel && endpoint_for(path, role),
            channel: Vec::new(),
        }
    }

    /// A production agent sandbox, bound to the launch policy's role.
    pub fn linux_agent(role: &str) -> Self {
        Self::of(LaunchPath::LinuxAgent, role)
    }

    pub fn browser() -> Self {
        Self::of(LaunchPath::Browser, "")
    }

    pub fn canary() -> Self {
        Self::of(LaunchPath::Canary, "")
    }

    pub fn parser_child() -> Self {
        Self::of(LaunchPath::ParserChild, "")
    }

    pub fn usage_query() -> Self {
        Self::of(LaunchPath::UsageQuery, "")
    }

    pub fn runtime_isolated() -> Self {
        Self::of(LaunchPath::RuntimeIsolated, "")
    }

    pub fn tier2_process() -> Self {
        Self::of(LaunchPath::Tier2Process, "")
    }

    pub fn tool_server() -> Self {
        Self::of(LaunchPath::ToolServer, "")
    }

    pub fn check_launch() -> Self {
        Self::of(LaunchPath::CheckLaunch, "")
    }

    pub fn path(&self) -> LaunchPath {
        self.path
    }

    /// Add the turn's channel to `mounts`. Refused unless this row holds
    /// an endpoint for its role.
    #[cfg(target_os = "linux")]
    pub fn mount_channel(
        &mut self,
        mount: &crate::worker_cli_mount::WorkerCliMount,
        mounts: &mut Vec<String>,
        workspace: &Path,
        binds: &[&wefton_execution_ports::linux_launch_inputs::LinuxBind],
    ) -> std::io::Result<()> {
        if !self.endpoint || !self.channel.is_empty() {
            return Err(refused());
        }
        let mut channel = Vec::new();
        mount.append(&mut channel, workspace, binds)?;
        mounts.extend_from_slice(&channel);
        self.channel = channel;
        Ok(())
    }

    /// The check every start makes on bubblewrap's own options: nothing
    /// may arrive at the channel's paths, in any spelling or through a
    /// link, except the mounts this value added itself — and no mount of
    /// any kind may land over wefton's own mark or over a folder above
    /// it unless a genuine mark later in these same options wins it
    /// back. Stops where the command begins; an option it does not know
    /// is refused.
    pub fn admit<S: AsRef<OsStr>>(&self, options: &[S]) -> std::io::Result<()> {
        let options: Vec<&OsStr> = options.iter().map(AsRef::as_ref).collect();
        let own: Vec<&OsStr> = self.channel.iter().map(OsStr::new).collect();
        // First pass: resolve every destination through the links and
        // binds the earlier options made, and note the genuine mark
        // establishments — a 4-word mark that still lands at the mark
        // after those links (a `--symlink` redirecting the mark makes
        // the establishment fake, so it wins nothing back).
        let mut resolved: Vec<Resolved> = Vec::new();
        let mut genuine: Vec<usize> = Vec::new();
        let mut guest = Guest::default();
        let mut at = 0;
        while at < options.len() {
            let started = at;
            let word = options[at].to_str().ok_or_else(refused)?;
            if word == "--" || !word.starts_with("--") {
                break;
            }
            let (length, kind) = shape(word).ok_or_else(refused)?;
            let option = options.get(at..at + length).ok_or_else(refused)?;
            at += length;
            if is_mark_establishment(&options, started) && mark_lands_home(&guest) {
                genuine.push(started);
            }
            if kind == Kind::Other {
                continue;
            }
            let mine = own.windows(length).any(|window| window == option);
            let named = anchored(Path::new(option[length - 1])).ok_or_else(refused)?;
            let lands = guest.follow(&named).ok_or_else(refused)?;
            let source = (length > 2).then(|| Path::new(option[1]).to_path_buf());
            match (kind, source.as_deref()) {
                (Kind::Bind, Some(source)) => {
                    guest.binds.push((lands.clone(), source.to_path_buf()));
                }
                (Kind::Link, Some(target)) => {
                    guest.links.push((named.clone(), target.to_path_buf()));
                }
                _ => {}
            }
            resolved.push(Resolved {
                started,
                word: word.to_owned(),
                kind,
                named,
                lands,
                source,
                mine,
            });
        }
        // Second pass: the checks, with every genuine mark known.
        for found in &resolved {
            if found.mine {
                continue;
            }
            if in_channel(&found.named) || in_channel(&found.lands) {
                return Err(refused());
            }
            // A mount of any kind over the mark hides it from the wall
            // that reads it, and so does one over a folder above it
            // (`/` or `/run`). Every builder puts its own mark last,
            // so a cover earlier in these same options is harmless
            // (the mark wins it back) while any other cover — after
            // the mark, or with no mark at all — is refused. The
            // mark's own words are not an attack on it.
            if places_at(&found.word, found.kind)
                && (covers_mark(&found.named) || covers_mark(&found.lands))
                && !genuine.contains(&found.started)
                && !genuine.iter().any(|later| *later > found.started)
            {
                return Err(refused());
            }
            let under = Path::new(CHANNEL_DIR).strip_prefix(&found.lands).ok();
            match (found.kind, found.source.as_deref()) {
                // A folder put over a parent of the channel must not
                // bring the channel's folder with it.
                (Kind::Bind, Some(source)) => {
                    if under.is_some_and(|rest| source.join(rest).symlink_metadata().is_ok())
                        || is_a_channel(source)
                    {
                        return Err(refused());
                    }
                }
                (Kind::Content | Kind::Link, _) if under.is_some() => return Err(refused()),
                _ => {}
            }
        }
        Ok(())
    }
}

/// One mount option with its destination resolved through the links
/// and binds the earlier options made.
struct Resolved {
    started: usize,
    word: String,
    kind: Kind,
    named: PathBuf,
    lands: PathBuf,
    source: Option<PathBuf>,
    mine: bool,
}

/// True when the option places something at its destination — a bind,
/// a link, a file or layer with content, or a fresh filesystem — as
/// opposed to only creating a directory or changing a mode. Only a
/// placing option over the mark can hide it from the wall that reads
/// it.
fn places_at(word: &str, kind: Kind) -> bool {
    match kind {
        Kind::Bind | Kind::Link | Kind::Content => true,
        Kind::Empty => matches!(word, "--tmpfs" | "--proc" | "--dev" | "--mqueue"),
        Kind::Other => false,
    }
}

/// What an option of bubblewrap puts at its destination, its last word.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A host file or folder.
    Bind,
    /// A link.
    Link,
    /// A file or layer with content.
    Content,
    /// An empty folder or a change of mode.
    Empty,
    /// Nothing: not a mount.
    Other,
}

/// The number of words of an option, itself included, and its kind.
fn shape(option: &str) -> Option<(usize, Kind)> {
    Some(match option {
        "--bind" | "--bind-try" | "--ro-bind" | "--ro-bind-try" | "--dev-bind"
        | "--dev-bind-try" => (3, Kind::Bind),
        "--symlink" => (3, Kind::Link),
        "--file" | "--bind-data" | "--ro-bind-data" | "--bind-fd" | "--ro-bind-fd" => {
            (3, Kind::Content)
        }
        "--overlay" => (4, Kind::Content),
        "--tmp-overlay" | "--ro-overlay" => (2, Kind::Content),
        "--dir" | "--tmpfs" | "--proc" | "--dev" | "--mqueue" | "--remount-ro" => (2, Kind::Empty),
        "--chmod" => (3, Kind::Empty),
        "--setenv" => (3, Kind::Other),
        "--args" | "--argv0" | "--unsetenv" | "--userns" | "--userns2" | "--pidns" | "--uid"
        | "--gid" | "--hostname" | "--chdir" | "--lock-file" | "--sync-fd" | "--exec-label"
        | "--file-label" | "--cap-add" | "--cap-drop" | "--perms" | "--size" | "--seccomp"
        | "--add-seccomp-fd" | "--block-fd" | "--userns-block-fd" | "--info-fd"
        | "--json-status-fd" | "--overlay-src" => (2, Kind::Other),
        "--share-net"
        | "--level-prefix"
        | "--clearenv"
        | "--die-with-parent"
        | "--new-session"
        | "--as-pid-1"
        | "--disable-userns"
        | "--assert-userns-disabled" => (1, Kind::Other),
        other if other.starts_with("--unshare-") && !other.contains('=') => (1, Kind::Other),
        _ => return None,
    })
}

/// The one reading of a destination: anchored at the guest's root, as
/// bubblewrap takes it, without `.`, doubled or trailing slashes. `None`
/// for what cannot be told by name (empty, or with `..`).
fn anchored(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let mut anchored = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => anchored.push(name),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    Some(anchored)
}

/// The links and host folders the earlier options put into the guest.
#[derive(Default)]
struct Guest {
    links: Vec<(PathBuf, PathBuf)>,
    binds: Vec<(PathBuf, PathBuf)>,
}

impl Guest {
    /// The link at `path` in the guest, made by an option or lying in a
    /// bound host folder.
    fn link_at(&self, path: &Path) -> Option<PathBuf> {
        if let Some((_, target)) = self.links.iter().rev().find(|(link, _)| link == path) {
            return Some(target.clone());
        }
        let (rest, source) = self.binds.iter().rev().find_map(|(mounted, source)| {
            let rest = path.strip_prefix(mounted).ok()?;
            (!rest.as_os_str().is_empty()).then_some((rest, source))
        })?;
        std::fs::read_link(source.join(rest)).ok()
    }

    /// Where `path` (anchored) lands after its links. `None` for a loop.
    fn follow(&self, path: &Path) -> Option<PathBuf> {
        let mut steps = 0;
        let mut lands = PathBuf::from("/");
        for part in path.components().skip(1) {
            lands.push(part);
            while let Some(target) = self.link_at(&lands) {
                steps += 1;
                if steps > 40 {
                    return None;
                }
                lands.pop();
                // A link's own `..` steps count from where the link is.
                for part in target.components() {
                    match part {
                        Component::RootDir => lands = PathBuf::from("/"),
                        Component::ParentDir => {
                            lands.pop();
                        }
                        Component::Normal(name) => lands.push(name),
                        Component::CurDir | Component::Prefix(_) => {}
                    }
                }
            }
        }
        Some(lands)
    }
}

/// The source side: a channel's own socket or the folder that holds it,
/// put somewhere else.
fn is_a_channel(source: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        let socket = |path: &Path| {
            path.file_name().is_some_and(|name| name == "cli.sock")
                && std::fs::metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
        };
        let real = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
        socket(&real) || socket(&real.join("cli.sock"))
    }
    #[cfg(not(unix))]
    {
        let _ = source;
        false
    }
}

/// A bind list never names the channel: neither a path in it, nor a
/// folder that holds it, nor the host side of it: the socket, its folder,
/// or the host folders every channel folder lies in. (The options of the
/// host view at `/host` are not a bind list; the channel's server refuses
/// every process outside its own turn.)
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn admit_bind(source: &Path, destination: &Path) -> std::io::Result<()> {
    let path = anchored(destination).ok_or_else(refused)?;
    if in_channel(&path)
        || Path::new(CHANNEL_DIR).starts_with(&path)
        || covers_mark(&path)
        || is_a_channel(source)
        || std::fs::canonicalize(source)
            .is_ok_and(|real| real == Path::new("/") || real == Path::new("/tmp"))
    {
        return Err(refused());
    }
    Ok(())
}

fn refused() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, REFUSED)
}

fn in_channel(anchored: &Path) -> bool {
    anchored.starts_with(CHANNEL_DIR)
}

/// True when a mount at `at` covers wefton's own mark: at the mark
/// itself or at a folder above it. Below the mark is harmless (the
/// mark stays in the table).
fn covers_mark(at: &Path) -> bool {
    Path::new(wefton_contracts::sandbox_role::SANDBOX_MARK).starts_with(at)
}

/// True when the exact four words every builder emits start at
/// `at` (`--tmpfs <mark> --remount-ro <mark>`). A lone `--tmpfs
/// <mark>` without the remount is no establishment: it is the attack,
/// not the mark.
fn is_mark_establishment(options: &[&OsStr], at: usize) -> bool {
    let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
    options.get(at).is_some_and(|word| *word == "--tmpfs")
        && options.get(at + 1).is_some_and(|next| *next == mark)
        && options
            .get(at + 2)
            .is_some_and(|next| *next == "--remount-ro")
        && options.get(at + 3).is_some_and(|next| *next == mark)
}

/// True when the mark still lands at itself after the links the
/// earlier options made: a `--symlink` redirecting the mark (or a
/// folder above it) makes the establishment that follows fake, so the
/// four words win nothing back.
fn mark_lands_home(guest: &Guest) -> bool {
    let mark = PathBuf::from(wefton_contracts::sandbox_role::SANDBOX_MARK);
    guest.follow(&mark).as_deref() == Some(mark.as_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_names_a_distinct_path() {
        let paths = [
            LaunchPath::LinuxAgent,
            LaunchPath::Browser,
            LaunchPath::Canary,
            LaunchPath::ParserChild,
            LaunchPath::UsageQuery,
            LaunchPath::RuntimeIsolated,
            LaunchPath::Tier2Process,
            LaunchPath::CheckLaunch,
            LaunchPath::WinAgent,
            LaunchPath::ToolServer,
        ];
        for path in paths {
            let found = row(path);
            assert_eq!(found.path, path);
            assert!(!found.mounts.is_empty());
        }
    }

    #[test]
    fn endpoints_go_to_channeled_roles_only() {
        for role in wefton_contracts::sandbox_role::LAUNCH_ROLES {
            assert!(endpoint_for(LaunchPath::LinuxAgent, role), "{role}");
        }
        for bad in ["", "Dispatcher", "root", "worker\nx", "host"] {
            assert!(!endpoint_for(LaunchPath::LinuxAgent, bad), "{bad:?}");
        }
        for role in ["worker", "engineer"] {
            assert!(endpoint_for(LaunchPath::WinAgent, role), "{role}");
        }
        for role in ["reviewer", "researcher", "dispatcher", ""] {
            assert!(!endpoint_for(LaunchPath::WinAgent, role), "{role}");
        }
        for path in [
            LaunchPath::Browser,
            LaunchPath::Canary,
            LaunchPath::ParserChild,
            LaunchPath::UsageQuery,
            LaunchPath::RuntimeIsolated,
            LaunchPath::Tier2Process,
            LaunchPath::CheckLaunch,
        ] {
            for role in wefton_contracts::sandbox_role::LAUNCH_ROLES {
                assert!(!endpoint_for(path, role), "{path:?} {role}");
            }
        }
    }

    #[test]
    fn index_mount_skips_the_dispatcher_only() {
        assert!(!index_for(LaunchPath::LinuxAgent, "dispatcher"));
        for role in ["worker", "engineer", "reviewer", "researcher"] {
            assert!(index_for(LaunchPath::LinuxAgent, role), "{role}");
        }
        for bad in ["", "host", "root"] {
            assert!(!index_for(LaunchPath::LinuxAgent, bad), "{bad:?}");
        }
        for path in [
            LaunchPath::Browser,
            LaunchPath::Canary,
            LaunchPath::ParserChild,
            LaunchPath::UsageQuery,
            LaunchPath::RuntimeIsolated,
            LaunchPath::Tier2Process,
            LaunchPath::CheckLaunch,
            LaunchPath::WinAgent,
        ] {
            assert!(!index_for(path, "worker"), "{path:?}");
        }
    }

    #[test]
    fn only_the_table_s_own_channel_mounts_are_admitted() {
        let plain = Launch::browser();
        for destination in [
            "/run/wefton-worker/cli.sock",
            "/run/wefton-worker",
            "/run//wefton-worker/./bin/wefton",
            "/run/x/../wefton-worker/cli.sock",
        ] {
            for option in ["--bind", "--ro-bind", "--symlink", "--ro-bind-data"] {
                for launch in [&plain, &Launch::linux_agent("worker")] {
                    assert!(
                        launch.admit(&[option, "/tmp/x", destination]).is_err(),
                        "{option} {destination}"
                    );
                }
            }
            assert!(plain.admit(&["--tmpfs", destination]).is_err());
            assert!(admit_bind(Path::new("/x"), Path::new(destination)).is_err());
        }
        assert!(admit_bind(Path::new("/x"), Path::new("/run")).is_err());
        assert!(admit_bind(Path::new("/x"), Path::new("/")).is_err());
        assert!(admit_bind(Path::new("/x"), Path::new("/run/wefton-index")).is_ok());
        // Ordinary mounts, and the guest command after `--`, pass. The
        // tmpfs over `/run` needs the trailing mark: a cover with no
        // mark to win it back is refused for the mark, not the channel.
        plain
            .admit(&[
                "--tmpfs",
                "/run",
                "--setenv",
                "PATH",
                "/run/wefton-worker/bin:/bin",
                "--tmpfs",
                "/run/wefton-sandbox",
                "--remount-ro",
                "/run/wefton-sandbox",
                "--",
                "--ro-bind",
                "/a",
                "/run/wefton-worker/cli.sock",
            ])
            .expect("no channel mount");
    }

    #[test]
    fn a_flag_without_a_word_hides_nothing_behind_it() {
        let options = [
            "--level-prefix",
            "--bind",
            "/x",
            "/run/wefton-worker/cli.sock",
        ];
        assert!(Launch::linux_agent("worker").admit(&options).is_err());
    }

    #[test]
    fn every_spelling_and_way_to_the_channel_is_refused() {
        let launch = Launch::linux_agent("worker");
        let refused = |options: &[&str]| {
            assert!(launch.admit(options).is_err(), "{options:?}");
        };
        for destination in [
            "run/wefton-worker/cli.sock",
            "./run/wefton-worker/cli.sock",
            "//run//wefton-worker/",
            "/run/./wefton-worker/bin/wefton",
            "run/wefton-worker",
            "/run/x/../wefton-worker/cli.sock",
            "../run/wefton-worker",
            "",
        ] {
            for option in [
                "--bind",
                "--ro-bind-try",
                "--file",
                "--bind-data",
                "--symlink",
            ] {
                refused(&[option, "/x", destination]);
            }
            refused(&["--tmpfs", destination]);
            refused(&["--dir", destination]);
        }
        // A link that leads there, by an option or lying in a bound folder.
        refused(&[
            "--symlink",
            "../run",
            "/var/run",
            "--bind",
            "/x",
            "/var/run/wefton-worker/s",
        ]);
        refused(&[
            "--symlink",
            "/run/wefton-worker",
            "/w",
            "--file",
            "3",
            "/w/cli.sock",
        ]);
        #[cfg(unix)]
        {
            let tree =
                std::env::temp_dir().join(format!("wefton-launch-link-{}", std::process::id()));
            std::fs::create_dir_all(&tree).unwrap();
            let _ = std::os::unix::fs::symlink("/run", tree.join("out"));
            let folder = tree.to_str().unwrap().to_owned();
            refused(&[
                "--ro-bind",
                &folder,
                "/work",
                "--ro-bind",
                "/x",
                "/work/out/wefton-worker/s",
            ]);
            std::fs::remove_dir_all(&tree).unwrap();
        }
        // A link or a file put where a parent of the channel is.
        refused(&["--symlink", "/tmp/x", "/run"]);
        refused(&["--file", "3", "run"]);
        // Forms that cannot be read.
        refused(&["--bind=/x", "/run/wefton-worker/cli.sock"]);
        refused(&["--ro-bind=/x=/y"]);
        refused(&["--no-such-option", "/a"]);
        refused(&["--bind", "/x"]);
        launch
            .admit(&[
                "--unshare-pid",
                "--symlink",
                "usr/lib",
                "/lib",
                "--tmpfs",
                "/run",
                "--args",
                "7",
                "--chdir",
                "/work",
                "--tmpfs",
                "/run/wefton-sandbox",
                "--remount-ro",
                "/run/wefton-sandbox",
                "/bin/sh",
                "--bind",
                "/x",
                "/run/wefton-worker",
            ])
            .expect("no channel mount before the command");
    }

    #[test]
    fn mark_covers_are_refused_unless_a_later_mark_wins() {
        let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
        let launch = Launch::linux_agent("worker");
        // A bind or tmpfs over the mark, with no mark to win it back.
        for options in [
            vec!["--ro-bind", "/tmp/x", mark],
            vec!["--bind", "/tmp/x", mark],
            vec!["--ro-bind-try", "/tmp/x", mark],
            vec!["--tmpfs", mark],
        ] {
            assert!(launch.admit(&options).is_err(), "{options:?}");
        }
        // Over a folder above the mark, with no mark to win it back.
        for dest in ["/", "/run"] {
            assert!(
                launch.admit(&["--tmpfs", dest]).is_err(),
                "tmpfs over {dest}"
            );
            assert!(
                launch.admit(&["--ro-bind", "/tmp/x", dest]).is_err(),
                "bind over {dest}"
            );
        }
        // The genuine mark's own words pass.
        launch
            .admit(&["--tmpfs", mark, "--remount-ro", mark])
            .expect("the mark itself passes");
        // A cover before a later mark passes: the mark wins it back
        // (every builder puts its mark last for this reason).
        for cover in [
            vec!["--tmpfs", "/"],
            vec!["--tmpfs", "/run"],
            vec!["--ro-bind", "/tmp/x", mark],
        ] {
            let mut options = cover;
            options.extend(["--tmpfs", mark, "--remount-ro", mark]);
            assert!(launch.admit(&options).is_ok(), "{options:?}");
        }
        // A cover after the mark is refused: nothing wins it back.
        assert!(
            launch
                .admit(&["--tmpfs", mark, "--remount-ro", mark, "--tmpfs", "/run",])
                .is_err(),
            "a tmpfs over /run after the mark hides it"
        );
        // Below the mark is harmless: the mark stays in the table.
        let below = format!("{mark}/sub");
        launch
            .admit(&["--tmpfs", below.as_str()])
            .expect("below the mark passes");
        // Caller binds at the mark are refused too.
        assert!(admit_bind(Path::new("/x"), Path::new(mark)).is_err());
    }

    #[test]
    fn every_mount_kind_over_the_mark_is_refused() {
        let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
        let launch = Launch::linux_agent("worker");
        // Every way to place something over the mark or a folder above
        // it, with no mark to win it back (review P2 repro list).
        for options in [
            vec!["--dev", mark],
            vec!["--dev", "/run"],
            vec!["--proc", mark],
            vec!["--proc", "/"],
            vec!["--mqueue", mark],
            vec!["--file", "3", mark],
            vec!["--bind-data", "x", "/run"],
            vec!["--ro-bind-data", "x", mark],
            vec!["--bind-fd", "5", mark],
            vec!["--ro-bind-fd", "5", "/run"],
            vec!["--overlay", "/a", "/b", mark],
            vec!["--tmp-overlay", mark],
            vec!["--ro-overlay", "/"],
            vec!["--symlink", "/tmp/x", mark],
            vec!["--symlink", "/tmp/x", "/run"],
        ] {
            assert!(launch.admit(&options).is_err(), "{options:?}");
        }
        // A cover before a later genuine mark passes, whatever the
        // kind (every builder puts its mark last for this reason).
        for cover in [
            vec!["--dev", "/run"],
            vec!["--proc", mark],
            vec!["--ro-bind-fd", "5", mark],
            vec!["--tmp-overlay", mark],
        ] {
            let mut options = cover;
            options.extend(["--tmpfs", mark, "--remount-ro", mark]);
            assert!(launch.admit(&options).is_ok(), "{options:?}");
        }
        // Making a directory or changing a mode hides nothing: those
        // pass even over the mark's folders.
        for options in [
            vec!["--dir", "/run"],
            vec!["--remount-ro", "/"],
            vec!["--chmod", "755", "/run"],
        ] {
            assert!(launch.admit(&options).is_ok(), "{options:?}");
        }
    }

    #[test]
    fn a_symlink_redirect_makes_the_mark_establishment_fake() {
        let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
        let launch = Launch::linux_agent("worker");
        // The four mark words after a redirect mount at the redirect
        // target, not at the mark: they win nothing back, so the
        // redirect itself is refused.
        for link in [mark, "/run"] {
            let options = vec![
                "--symlink",
                "/tmp/elsewhere",
                link,
                "--tmpfs",
                mark,
                "--remount-ro",
                mark,
            ];
            assert!(launch.admit(&options).is_err(), "{options:?}");
        }
        // A redirect below the mark harms nothing: the mark still
        // lands home.
        let below = format!("{mark}/sub");
        launch
            .admit(&[
                "--symlink",
                "/tmp/x",
                below.as_str(),
                "--tmpfs",
                mark,
                "--remount-ro",
                mark,
            ])
            .expect("a link below the mark leaves the mark genuine");
    }
}

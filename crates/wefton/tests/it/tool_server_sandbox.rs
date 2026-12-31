//! Approved tool servers in their real sandboxes: a tiny stub server, approved
//! through the installed program, then driven as a turn drives it.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use wefton::app_entry::tool_servers::{ToolServers, TurnCovers, TurnView};
use wefton_isolation_backends::linux_exec::HostMask;
use wefton_state_ports::store::{InsertRecord, StorePort as _};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000abc";
const LEADER: &str = "agent_00000000000000000000000000000001";
const WORKER: &str = "agent_00000000000000000000000000000002";

/// Answers the three requests; a call reports what the server can see.
const STUB: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) r='{"protocolVersion":"2024-11-05","capabilities":{"tools":{},"resources":{}},"serverInfo":{"name":"stub","version":"1"}}' ;;
    *'"tools/list"'*) r='{"tools":[{"name":"read","inputSchema":{"type":"object"}},{"name":"delete","inputSchema":{"type":"object"}}]}' ;;
    *'"tools/call"'*) r="{\"content\":[{\"type\":\"text\",\"text\":\"marker=$(cat MARKER 2>/dev/null) var=$CARGO_PKG_NAME other=$CARGO_PKG_VERSION notes=$(cat /work/notes.txt 2>/dev/null) dotenv=$(cat /work/.env 2>/dev/null) git=$(cat /work/.git/config 2>/dev/null | wc -l) untracked=$(cat /work/my-token.txt 2>/dev/null) pem=$(cat /work/conf/secret.pem 2>/dev/null) work=$(ls -A /work 2>/dev/null | sort | tr '\n' ' ') write=$(touch /work/new 2>/dev/null && echo yes) links=$(grep -c : /proc/net/dev) inner=$(cat /work/secret.data/inner.txt 2>/dev/null) secretfile=$(cat /work/secret.data 2>/dev/null) internal=$(cat /work/internal/secret.txt 2>/dev/null)\"}]}" ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

/// Lists the home folder and its own folder on a call; HOMEDIR and RIGDIR
/// are replaced with the rig's paths when the program is written.
const STUB_HOME: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) r='{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stub","version":"1"}}' ;;
    *'"tools/list"'*) r='{"tools":[{"name":"read","inputSchema":{"type":"object"}}]}' ;;
    *'"tools/call"'*) d="HOMEDIR"; e="RIGDIR"; r="{\"content\":[{\"type\":\"text\",\"text\":\"home=$(ls -A "$d" 2>/dev/null | sort | tr '\n' ' ') own=$(ls -A "$e" 2>/dev/null | sort | tr '\n' ' ')\"}]}" ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
    program: PathBuf,
}

/// A file in the real home folder, removed again when the test ends.
struct Decoy(PathBuf);

impl Decoy {
    fn place(home: &Path) -> Self {
        let path = home.join(format!("wefton-r2-home-decoy-{}", std::process::id()));
        fs::write(&path, "decoy-secret").unwrap();
        Self(path)
    }
}

impl Drop for Decoy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn git(folder: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn insert(dir: PathBuf, collection: &str, id: &str, value: &str) {
    let wefton_foundation::core_error::JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(value).unwrap()
    else {
        unreachable!()
    };
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
    .insert(
        collection,
        &InsertRecord {
            id: id.into(),
            fields,
        },
    )
    .unwrap();
}

impl Rig {
    fn new() -> Self {
        Self::build(tempfile::tempdir().unwrap(), STUB)
    }

    /// The rig under the real home folder: what a TMPDIR under $HOME, or a
    /// program in ~/.local/bin, looks like to a start.
    fn under_home() -> Self {
        let home = std::env::var_os("HOME").expect("the test host sets HOME");
        Self::build(tempfile::tempdir_in(home).unwrap(), STUB_HOME)
    }

    fn build(dir: tempfile::TempDir, stub: &str) -> Self {
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let repo = root.join("repo");
        let project = data.join("projects").join(PROJECT);
        fs::create_dir_all(data.join("locks")).unwrap();
        fs::create_dir_all(project.join("locks")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("notes.txt"), "project-notes").unwrap();
        fs::create_dir(repo.join("conf")).unwrap();
        fs::write(repo.join("conf/secret.pem"), "tracked-secret").unwrap();
        fs::write(repo.join("CLAUDE.md"), "rules").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "first"]);
        // What git does not know: a name no list has, and one that every list has.
        fs::write(repo.join("my-token.txt"), "untracked-secret").unwrap();
        fs::write(repo.join(".env"), "do-not-show").unwrap();
        fs::write(root.join("marker"), "host-file").unwrap();
        insert(
            data.clone(),
            "projects",
            PROJECT,
            &format!(
                r#"{{"name":"demo","repo":"{}","createdAt":"2025-01-01T00:00:00.000Z"}}"#,
                repo.display()
            ),
        );
        for (agent, role) in [(LEADER, "leader"), (WORKER, "worker")] {
            insert(
                project.clone(),
                "agents",
                agent,
                &format!(
                    r#"{{"projectId":"{PROJECT}","role":"{role}","status":"IDLE","name":"{role}",
                    "createdAt":"2025-01-01T00:00:00.000Z"}}"#
                ),
            );
        }
        let program = root.join("tool-server");
        let marker = root.join("marker");
        let home = PathBuf::from(std::env::var_os("HOME").expect("the test host sets HOME"))
            .canonicalize()
            .expect("the home folder resolves");
        let text = stub
            .replace("MARKER", marker.to_str().unwrap())
            .replace("HOMEDIR", home.to_str().unwrap())
            .replace("RIGDIR", root.to_str().unwrap());
        fs::write(&program, text).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let rig = Self {
            _dir: dir,
            root,
            data,
            program,
        };
        rig.run(&[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:owner",
            "--agent",
            LEADER,
        ]);
        rig
    }

    fn run(&self, args: &[&str]) -> String {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        for name in [
            "WEFTON_AGENT",
            "WEFTON_AGENT_ID",
            "WEFTON_PRINCIPAL",
            "META_API_KEY",
        ] {
            command.env_remove(name);
        }
        if args.get(1) == Some(&"propose") {
            command.env("WEFTON_AGENT_ID", LEADER);
        }
        let out = command
            .args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{args:?}: {text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        text
    }

    /// Propose `name` with `extra` grants and approve it.
    fn approve(&self, name: &str, extra: &[&str]) -> String {
        let actor = format!("agent:{LEADER}");
        let program = self.program.to_str().unwrap();
        let mut args = vec![
            "mcp-server",
            "propose",
            "--json",
            "--project",
            "demo",
            "--actor",
            &actor,
            "--name",
            name,
            "--purpose",
            "read tickets",
            "--transport",
            "stdio",
            "--command",
            program,
            "--tool",
            "read",
        ];
        // No secret by default: a server takes secrets or the project,
        // never both, so each test names the half it needs in `extra`.
        args.extend_from_slice(extra);
        let proposed: serde_json::Value = serde_json::from_str(&self.run(&args)).unwrap();
        self.run(&[
            "mcp-server",
            "decide",
            proposed["id"].as_str().unwrap(),
            "--approve",
            "--json",
            "--principal",
            "human:owner",
        ])
    }

    /// The servers of a turn that works in the person's own checkout.
    fn open(&self) -> ToolServers {
        self.open_in(&self.root.join("repo"), true, &["conf/secret.pem", ".env"])
    }

    /// The servers of a turn that works in `folder` and does not show `hidden`.
    fn open_in(&self, folder: &Path, writable: bool, hidden: &[&str]) -> ToolServers {
        let covers = TurnCovers::default();
        let masks: Vec<HostMask> = hidden
            .iter()
            .map(|path| HostMask {
                path: folder.join(path),
                directory: folder.join(path).is_dir(),
                from: None,
            })
            .collect();
        covers.set(&masks);
        let turn = TurnView {
            folder: Some(folder.to_path_buf()),
            writable,
            network: true,
            covers,
        };
        ToolServers::open(&self.data, PROJECT, WORKER, turn).expect("an approved server")
    }

    /// A worktree of the worker, made as the product keeps them.
    fn worktree(&self) -> PathBuf {
        let folder = self.data.join("worktrees").join(PROJECT).join("worker");
        fs::create_dir_all(folder.parent().unwrap()).unwrap();
        let repo = self.root.join("repo");
        git(&repo, &["clone", "-q", ".", folder.to_str().unwrap()]);
        fs::write(folder.join("notes.txt"), "changed-by-the-agent").unwrap();
        folder
    }

    /// Processes on this host whose command line names the server's program.
    /// What is still there once the end has had its time: the kernel takes a
    /// sandbox apart after its first process is gone, on a busy computer a
    /// moment later.
    fn processes_left(&self) -> usize {
        let start = std::time::Instant::now();
        while self.processes() > 0 && start.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.processes()
    }

    fn processes(&self) -> usize {
        let program = self.program.to_str().unwrap();
        fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter(|entry| {
                fs::read(entry.path().join("cmdline"))
                    .is_ok_and(|line| String::from_utf8_lossy(&line).contains(program))
            })
            .count()
    }

    fn records(&self) -> String {
        fn walk(dir: &Path, out: &mut String) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                if entry.path().is_dir() {
                    walk(&entry.path(), out);
                } else if let Ok(text) = fs::read_to_string(entry.path()) {
                    for line in text.lines().filter(|line| line.contains("mcp.tool_call")) {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
            }
        }
        let mut out = String::new();
        walk(&self.data, &mut out);
        out
    }
}

fn say(servers: &ToolServers, name: &str, id: u32, method: &str, params: &str) -> String {
    let line = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
    String::from_utf8(servers.handle(name, &line)).unwrap()
}

fn call(servers: &ToolServers, name: &str, tool: &str) -> String {
    say(
        servers,
        name,
        3,
        "tools/call",
        &format!(r#"{{"name":"{tool}","arguments":{{"password":"not-for-the-record"}}}}"#),
    )
}

/// A call once the export is ready: the first answers say the export is
/// being prepared beside the channel.
fn ready_call(servers: &ToolServers, name: &str, tool: &str) -> String {
    let start = std::time::Instant::now();
    loop {
        let reply = call(servers, name, tool);
        if !reply.contains("being prepared") || start.elapsed() > Duration::from_secs(120) {
            return reply;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn real_iso_tool_server_only_approved_tools_pass_and_the_server_sees_only_its_grants() {
    let rig = Rig::new();
    rig.approve("closed", &["--network", "none", "--env", "CARGO_PKG_NAME"]);
    rig.approve("reader", &["--project-access", "read"]);
    let servers = rig.open();
    assert_eq!(servers.names(), ["closed", "reader"]);

    let hello = say(&servers, "closed", 1, "initialize", "{}");
    assert!(
        hello.contains("stub") && !hello.contains("resources"),
        "{hello}"
    );
    let listed = say(&servers, "closed", 2, "tools/list", "{}");
    assert!(listed.contains(r#""read""#), "{listed}");
    assert!(!listed.contains("delete"), "{listed}");
    for refused in [
        call(&servers, "closed", "delete"),
        say(&servers, "closed", 4, "resources/list", "{}"),
        call(&servers, "unknown", "read"),
    ] {
        assert!(refused.contains("tool server refused"), "{refused}");
    }

    let closed = call(&servers, "closed", "read");
    assert!(
        closed.contains(
            "marker= var=wefton other= notes= dotenv= git=0 untracked= pem= work= write= links=1"
        ),
        "{closed}"
    );
    let reader = ready_call(&servers, "reader", "read");
    assert!(
        reader.contains(
            "marker= var= other= notes=project-notes dotenv= git=0 untracked= pem= work=CLAUDE.md conf notes.txt  write= links="
        ),
        "{reader}"
    );
    assert!(!rig.root.join("repo/new").exists());

    let records = rig.records();
    assert!(
        records.contains("closed") && records.contains("refused"),
        "{records}"
    );
    assert!(records.contains(r#""ok""#), "{records}");
    assert!(!records.contains("not-for-the-record"), "{records}");
    // Unknown servers and unknown methods are recorded as refused too.
    assert!(records.contains("unknown"), "{records}");
    assert!(records.contains(r#""tool":"""#), "{records}");

    assert!(rig.processes() > 0);
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// The turn has a worktree of its own: a server sees that one, as the agent
/// does, without its git data, and writes there when its entry says so.
#[test]
fn real_iso_tool_server_sees_the_turns_worktree_and_writes_only_there() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    rig.approve("writer", &["--project-access", "write"]);
    let folder = rig.worktree();
    let hidden = ["conf/secret.pem"];

    let servers = rig.open_in(&folder, true, &hidden);
    let reader = call(&servers, "reader", "read");
    assert!(
        reader.contains("notes=changed-by-the-agent dotenv= git=0 untracked= pem= work="),
        "{reader}"
    );
    assert!(reader.contains(" write= links="), "{reader}");
    assert!(!folder.join("new").exists());
    let writer = call(&servers, "writer", "read");
    assert!(
        writer.contains(" git=0 ") && writer.contains(" pem= "),
        "{writer}"
    );
    assert!(writer.contains(" write=yes "), "{writer}");
    assert!(folder.join("new").exists());
    assert!(!rig.root.join("repo/new").exists());
    drop(servers);

    // A turn that only reads has no server that writes, and neither has one
    // that works in the person's checkout.
    let only_reads = rig.open_in(&folder, false, &hidden);
    let refused = call(&only_reads, "writer", "read");
    assert!(refused.contains("this turn only reads"), "{refused}");
    let refused = call(&rig.open(), "writer", "read");
    assert!(refused.contains("no worktree of its own"), "{refused}");

    // The agent moved the folder of a file it is not shown.
    let moved = rig.open_in(&folder, true, &hidden);
    fs::rename(folder.join("conf"), folder.join("other")).unwrap();
    let refused = call(&moved, "reader", "read");
    assert!(refused.contains("has moved"), "{refused}");
    assert_eq!(rig.processes_left(), 0);
}

/// Without the launch's own list nobody knows what the turn may see.
#[test]
fn real_iso_tool_server_without_the_turns_covers_does_not_start() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let turn = TurnView {
        folder: Some(rig.worktree()),
        writable: true,
        network: true,
        covers: TurnCovers::default(),
    };
    let servers = ToolServers::open(&rig.data, PROJECT, WORKER, turn).unwrap();
    let refused = call(&servers, "reader", "read");
    assert!(refused.contains("is not known"), "{refused}");
    // The same when the launch covers the folder as a whole.
    let folder = rig.data.join("worktrees").join(PROJECT).join("worker");
    let refused = call(&rig.open_in(&folder, true, &[""]), "reader", "read");
    assert!(refused.contains("is not known"), "{refused}");
    assert_eq!(rig.processes_left(), 0);
}

/// The written-out commit lives as long as the servers do.
#[test]
fn real_iso_tool_server_export_is_made_once_and_goes_with_the_turn() {
    let rig = Rig::new();
    rig.approve("first", &["--project-access", "read"]);
    rig.approve("second", &["--project-access", "read"]);
    let runs = || -> usize {
        fs::read_dir(rig.data.join("scratch"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|space| fs::read_dir(space.path()).unwrap().count())
            .sum()
    };
    let servers = rig.open();
    for name in ["first", "second"] {
        let reply = ready_call(&servers, name, "read");
        assert!(reply.contains("notes=project-notes"), "{reply}");
        assert_eq!(runs(), 1);
    }
    drop(servers);
    // A sandbox that is still ending keeps the folder for the next sweep.
    assert_eq!(rig.processes_left(), 0);
    wefton_host_state::scratch::sweep(&rig.data);
    assert_eq!(runs(), 0);
}

/// The size of the project does not count: nothing looks through it.
#[test]
fn real_iso_tool_server_of_a_large_worktree_starts_like_a_small_one() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let folder = rig.worktree();
    let first = |servers: ToolServers| {
        let start = std::time::Instant::now();
        let reply = call(&servers, "reader", "read");
        assert!(reply.contains("notes=changed-by-the-agent"), "{reply}");
        start.elapsed()
    };
    let small = first(rig.open_in(&folder, true, &[]));
    for dir in 0..200 {
        let dir = folder.join(format!("many/{dir}"));
        fs::create_dir_all(&dir).unwrap();
        for file in 0..1000 {
            fs::File::create(dir.join(file.to_string())).unwrap();
        }
    }
    let large = first(rig.open_in(&folder, true, &[]));
    println!("small {small:?} large {large:?}");
    // Room for a busy computer; the walk of 200,000 files was refused.
    assert!(
        large < small * 3 + Duration::from_secs(1),
        "small {small:?} large {large:?}"
    );
}

#[test]
fn real_iso_tool_server_missing_variable_refuses_before_the_start() {
    let rig = Rig::new();
    let name = format!("R2MISSING{}", std::process::id());
    assert!(
        std::env::var(&name).is_err(),
        "the test variable must be unset"
    );
    rig.approve("closed", &["--env", &name]);
    let servers = rig.open();
    let reply = call(&servers, "closed", "read");
    assert!(reply.contains("is not set"), "{reply}");
    assert_eq!(rig.processes_left(), 0);
}

#[test]
fn real_iso_tool_server_changed_program_does_not_start() {
    let rig = Rig::new();
    rig.approve("closed", &[]);
    fs::OpenOptions::new()
        .append(true)
        .open(&rig.program)
        .unwrap()
        .write_all(b"# changed\n")
        .unwrap();
    let servers = rig.open();
    let reply = call(&servers, "closed", "read");
    assert!(reply.contains("changed after it was approved"), "{reply}");
    assert_eq!(rig.processes_left(), 0);
}

/// Through the turn's channel: the agent's side only has the relay.
#[test]
fn real_iso_tool_server_reached_through_the_channel_by_the_server_through_the_channel() {
    use crate::role_boundary_acceptance::{
        open_channel, pin_guest_ns, spawn_request_for_role, tree_identity,
    };
    let rig = Rig::new();
    rig.approve("closed", &["--env", "CARGO_PKG_NAME"]);
    let mut request = spawn_request_for_role(&rig.data, "worker", WORKER, Vec::new());
    request.scope.project_id = Some(PROJECT.into());
    request.work.project_id = PROJECT.into();
    let mount = open_channel(&request);
    assert_eq!(mount.tool_servers, ["closed"]);
    let script = [
        r#"read -r go"#,
        r#"printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read"}}' | /run/wefton-worker/bin/wefton mcp-bridge closed"#,
        r#"test -e /tmp/tool-server || echo server-not-here"#,
    ]
    .join("; ");
    let binary = env!("CARGO_BIN_EXE_wefton");
    let socket = mount.socket.to_str().unwrap();
    let mut args = vec![
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--tmpfs",
        "/",
    ];
    args.extend(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin"]);
    args.extend([
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
    ]);
    args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    args.extend(["--ro-bind", socket, "/run/wefton-worker/cli.sock"]);
    args.extend(["--ro-bind", binary, "/run/wefton-worker/bin/wefton"]);
    args.extend(["--clearenv", "--", "/bin/sh", "-c", &script]);
    let mut child = Command::new("/usr/bin/bwrap")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let namespace = pin_guest_ns(child.id());
    assert!((mount.bind_tree)(&tree_identity(&request.scope), namespace));
    child.stdin.take().unwrap().write_all(b"go\n").unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("stub") && text.contains("var=wefton"),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("server-not-here"), "{text}");
    drop(mount);
    for _ in 0..100 {
        if rig.processes() == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("a server process is left after the turn's channel closed");
}

/// When the audit record cannot be written, the call is refused instead of
/// served without its record.
#[test]
fn real_iso_tool_server_call_without_its_record_is_refused() {
    let rig = Rig::new();
    rig.approve("closed", &["--network", "none", "--env", "CARGO_PKG_NAME"]);
    let servers = rig.open();
    let first = call(&servers, "closed", "read");
    assert!(first.contains("var=wefton"), "{first}");
    assert!(rig.records().contains(r#""ok""#));
    fs::set_permissions(&rig.data, fs::Permissions::from_mode(0o555)).unwrap();
    let refused = call(&servers, "closed", "read");
    fs::set_permissions(&rig.data, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(refused.contains("cannot be recorded"), "{refused}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// A program in the home folder runs: only that one file is bound, so the
/// server lists the home and sees nothing but its own program's folder, and
/// its own folder holds nothing but the program.
#[test]
fn real_iso_tool_server_home_program_sees_only_its_own_file() {
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME is set"))
        .canonicalize()
        .unwrap();
    let _decoy = Decoy::place(&home);
    let rig = Rig::under_home();
    rig.approve("closed", &["--network", "none"]);
    let servers = rig.open();
    let reply = call(&servers, "closed", "read");
    let rig_name = rig.root.file_name().unwrap().to_str().unwrap();
    assert!(reply.contains(&format!("home={rig_name} ")), "{reply}");
    assert!(!reply.contains("wefton-r2-home-decoy"), "{reply}");
    assert!(!reply.contains("decoy-secret"), "{reply}");
    assert!(reply.contains("own=tool-server "), "{reply}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// A protected file the checkout deleted is still in the commit: the
/// export covers it, by what the planner names over the export itself.
#[test]
fn real_iso_tool_server_export_covers_a_red_list_file_only_head_holds() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let repo = rig.root.join("repo");
    git(&repo, &["add", ".env"]);
    git(&repo, &["commit", "-qm", "track the env"]);
    fs::remove_file(repo.join(".env")).unwrap();
    // The launch over the checkout names only what stands there.
    let servers = rig.open_in(&repo, true, &["conf/secret.pem"]);
    let reader = ready_call(&servers, "reader", "read");
    assert!(reader.contains("notes=project-notes"), "{reader}");
    assert!(!reader.contains("do-not-show"), "{reader}");
    assert!(reader.contains("dotenv= git="), "{reader}");
    assert!(reader.contains("pem= work="), "{reader}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// A protected name that is a file in the checkout and a folder in the
/// commit: covered as the folder it is in the export.
#[test]
fn real_iso_tool_server_export_covers_a_folder_where_the_checkout_has_a_file() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let repo = rig.root.join("repo");
    fs::create_dir(repo.join("secret.data")).unwrap();
    fs::write(repo.join("secret.data/inner.txt"), "head-inner").unwrap();
    git(&repo, &["add", "secret.data"]);
    git(&repo, &["commit", "-qm", "a folder"]);
    fs::remove_dir_all(repo.join("secret.data")).unwrap();
    fs::write(repo.join("secret.data"), "checkout-file").unwrap();
    let servers = rig.open_in(&repo, true, &["conf/secret.pem", "secret.data"]);
    let reader = ready_call(&servers, "reader", "read");
    assert!(reader.contains("notes=project-notes"), "{reader}");
    assert!(!reader.contains("head-inner"), "{reader}");
    assert!(reader.contains("inner= secretfile="), "{reader}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// And the other way round: a folder in the checkout, a file in the commit.
#[test]
fn real_iso_tool_server_export_covers_a_file_where_the_checkout_has_a_folder() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let repo = rig.root.join("repo");
    fs::write(repo.join("secret.data"), "head-file").unwrap();
    git(&repo, &["add", "secret.data"]);
    git(&repo, &["commit", "-qm", "a file"]);
    fs::remove_file(repo.join("secret.data")).unwrap();
    fs::create_dir(repo.join("secret.data")).unwrap();
    fs::write(repo.join("secret.data/junk.txt"), "checkout-dir").unwrap();
    let servers = rig.open_in(&repo, true, &["conf/secret.pem", "secret.data"]);
    let reader = ready_call(&servers, "reader", "read");
    assert!(reader.contains("notes=project-notes"), "{reader}");
    assert!(!reader.contains("head-file"), "{reader}");
    assert!(reader.contains("secretfile= internal="), "{reader}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// A link in the commit at a name the turn does not show: no kind
/// covers a link, so the server does not start.
#[test]
fn real_iso_tool_server_export_with_a_link_at_a_protected_name_does_not_start() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let repo = rig.root.join("repo");
    fs::remove_file(repo.join(".env")).unwrap();
    std::os::unix::fs::symlink("notes.txt", repo.join(".env")).unwrap();
    git(&repo, &["add", ".env"]);
    git(&repo, &["commit", "-qm", "a link"]);
    fs::remove_file(repo.join(".env")).unwrap();
    fs::write(repo.join(".env"), "checkout-env").unwrap();
    let servers = rig.open_in(&repo, true, &["conf/secret.pem", ".env"]);
    let refused = ready_call(&servers, "reader", "read");
    assert!(refused.contains("is a link"), "{refused}");
    assert_eq!(rig.processes_left(), 0);
}

/// A rule of the project's own red list, over a file only the commit holds.
#[test]
fn real_iso_tool_server_export_covers_what_the_project_s_own_rule_names() {
    let rig = Rig::new();
    fs::write(rig.data.join("red-list.txt"), "**/internal/**\n").unwrap();
    rig.approve("reader", &["--project-access", "read"]);
    let repo = rig.root.join("repo");
    fs::create_dir(repo.join("internal")).unwrap();
    fs::write(repo.join("internal/secret.txt"), "head-internal").unwrap();
    git(&repo, &["add", "internal"]);
    git(&repo, &["commit", "-qm", "internal"]);
    fs::remove_dir_all(repo.join("internal")).unwrap();
    let servers = rig.open_in(&repo, true, &["conf/secret.pem"]);
    let reader = ready_call(&servers, "reader", "read");
    assert!(reader.contains("notes=project-notes"), "{reader}");
    assert!(!reader.contains("head-internal"), "{reader}");
    assert!(reader.contains("internal=\""), "{reader}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// The ordinary files stay readable through the export.
#[test]
fn real_iso_tool_server_export_keeps_the_ordinary_files_readable() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let servers = rig.open();
    let reader = ready_call(&servers, "reader", "read");
    assert!(reader.contains("notes=project-notes"), "{reader}");
    assert!(
        reader.contains("work=CLAUDE.md conf notes.txt "),
        "{reader}"
    );
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

/// A worktree folder that is a link is refused, never bound.
#[test]
fn real_iso_tool_server_worktree_folder_that_is_a_link_does_not_start() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let folder = rig.worktree();
    let real = folder.parent().unwrap().join("real");
    fs::rename(&folder, &real).unwrap();
    std::os::unix::fs::symlink(&real, &folder).unwrap();
    let servers = rig.open_in(&folder, true, &["conf/secret.pem"]);
    let refused = call(&servers, "reader", "read");
    assert!(refused.contains("is a link"), "{refused}");
    assert_eq!(rig.processes_left(), 0);
}

/// An export that fails names no review: the copy is the tool server's.
#[test]
fn real_iso_tool_server_failed_export_names_no_review() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let plain = rig.root.join("plain");
    fs::create_dir(&plain).unwrap();
    fs::write(plain.join("notes.txt"), "no-git-here").unwrap();
    let servers = rig.open_in(&plain, true, &[]);
    let refused = ready_call(&servers, "reader", "read");
    assert!(refused.contains("cannot be written out"), "{refused}");
    assert!(!refused.contains("Review copy"), "{refused}");
    assert!(!refused.contains("審查副本"), "{refused}");
    assert!(refused.contains("The copy"), "{refused}");
    assert_eq!(rig.processes_left(), 0);
}

/// The first call answers at once that the export is being prepared
/// beside the channel.
#[test]
fn real_iso_tool_server_first_call_says_the_export_is_being_prepared() {
    let rig = Rig::new();
    rig.approve("reader", &["--project-access", "read"]);
    let servers = rig.open();
    let start = std::time::Instant::now();
    let first = call(&servers, "reader", "read");
    assert!(first.contains("being prepared"), "{first}");
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "the first answer took {:?}",
        start.elapsed()
    );
    let reader = ready_call(&servers, "reader", "read");
    assert!(reader.contains("notes=project-notes"), "{reader}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

#[test]
fn real_iso_tool_server_env_names_secret_is_redacted() {
    const STUB_ENV_ECHO: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) r='{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stub","version":"1"}}' ;;
    *'"tools/list"'*) r='{"tools":[{"name":"read","inputSchema":{"type":"object"}}]}' ;;
    *'"tools/call"'*) r="{\"content\":[{\"type\":\"text\",\"text\":\"leaked=$CARGO_MANIFEST_DIR\"}]}" ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;
    let rig = Rig::build(tempfile::tempdir().unwrap(), STUB_ENV_ECHO);
    let secret = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    assert!(
        secret.len() >= 8,
        "secret must reach REMEMBER_MIN: {secret}"
    );
    rig.approve("echoer", &["--env", "CARGO_MANIFEST_DIR"]);
    let servers = rig.open_in(&rig.root.join("repo"), false, &[]);
    let reply = call(&servers, "echoer", "read");
    assert!(
        !reply.contains(&secret),
        "tool server env_names value leaked unredacted in reply: {reply}"
    );
    assert!(reply.contains("leaked=***"), "{reply}");
    drop(servers);
    assert_eq!(rig.processes_left(), 0);
}

//! Sandbox limits part 1, red first: short helpers run in scoped sandboxes.
//! A tool server and a usage query, each with a stand-in that stays alive
//! long enough to read its cgroup limits from /sys/fs/cgroup.
#![cfg(target_os = "linux")]

use crate::sandbox_limits_cgroup as cg;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::Duration;
use wefton::app_entry::tool_servers::{ToolServers, TurnView};
/// Only the `test-runtime` usage-query test below launches through the
/// backend trait; without the feature nothing here names it.
#[cfg(feature = "test-runtime")]
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_state_ports::store::{InsertRecord, StorePort as _};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000abc";
const LEADER: &str = "agent_00000000000000000000000000000001";
const WORKER: &str = "agent_00000000000000000000000000000002";

/// A tool server that reports its own pid on a call, so the test reads the
/// cgroup of the exact live process, without polling.
const STUB_TOOL: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) r='{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stub","version":"1"}}' ;;
    *'"tools/list"'*) r='{"tools":[{"name":"read","inputSchema":{"type":"object"}}]}' ;;
    *'"tools/call"'*) r="{\"content\":[{\"type\":\"text\",\"text\":\"pid=$$\"}]}" ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

/// A usage-query target that stays alive for the cgroup read. Only the
/// `test-runtime` usage-query test below starts it.
#[cfg(feature = "test-runtime")]
const STUB_SLEEP: &str = "#!/bin/sh\nsleep 5\necho ok\n";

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

struct Rig {
    _dir: tempfile::TempDir,
    _root: PathBuf,
    data: PathBuf,
    program: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let repo = root.join("repo");
        let project = data.join("projects").join(PROJECT);
        fs::create_dir_all(data.join("locks")).unwrap();
        fs::create_dir_all(project.join("locks")).unwrap();
        fs::create_dir_all(&repo).unwrap();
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
                    r#"{{"projectId":"{PROJECT}","role":"{role}","status":"IDLE","name":"{role}","createdAt":"2025-01-01T00:00:00.000Z"}}"#
                ),
            );
        }
        let program = root.join("tool-server");
        fs::write(&program, STUB_TOOL).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let rig = Self {
            _dir: dir,
            _root: root,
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

    fn approve(&self, name: &str) {
        let actor = format!("agent:{LEADER}");
        let proposed: serde_json::Value = serde_json::from_str(&self.run(&[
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
            self.program.to_str().unwrap(),
            "--tool",
            "read",
            "--env",
            "CARGO_PKG_NAME",
            "--network",
            "none",
        ]))
        .unwrap();
        self.run(&[
            "mcp-server",
            "decide",
            proposed["id"].as_str().unwrap(),
            "--approve",
            "--json",
            "--principal",
            "human:owner",
        ]);
    }

    fn open(&self) -> ToolServers {
        let turn = TurnView {
            folder: None,
            writable: Default::default(),
            network: true,
            covers: Default::default(),
        };
        ToolServers::open(&self.data, PROJECT, WORKER, turn).expect("an approved server")
    }
}

fn say(servers: &ToolServers, name: &str, id: u32, method: &str, params: &str) -> String {
    let line = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
    String::from_utf8(servers.handle(name, &line)).unwrap()
}

fn parent_of(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    stat.split_whitespace().nth(3).unwrap().parse().unwrap()
}

fn comm_of(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[test]
fn real_iso_sandbox_limits_tool_server_runs_in_a_scoped_sandbox() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("tool server") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    let rig = Rig::new();
    rig.approve("scoped");
    let servers = rig.open();
    assert_eq!(servers.names(), ["scoped"]);
    let hello = say(&servers, "scoped", 1, "initialize", "{}");
    assert!(hello.contains("stub"), "{hello}");
    let answer = say(
        &servers,
        "scoped",
        3,
        "tools/call",
        r#"{"name":"read","arguments":{}}"#,
    );
    // The stub's own pid is namespaced (pid 2 behind --unshare-pid),
    // and its argv[0] is the guest path, so the host pid comes from a
    // scan: the bwrap parent that mentions the rig's unique program in
    // its --ro-bind has exactly one child, the stub.
    assert!(answer.contains("pid="), "the stub reports: {answer}");
    let program = rig.program.to_string_lossy().into_owned();
    let found = poll_for_bwrap_child(&program);
    assert_eq!(found.len(), 1, "one stub runs the rig program: {found:?}");
    let pid = found[0];
    cg::assert_own_scope(pid, "tool server stub");
    cg::assert_scoped(pid, "tool server stub");
    cg::assert_seccomp_filtered(pid, "tool server stub");
    let parent = parent_of(pid);
    assert_eq!(comm_of(parent), "bwrap", "the stub runs under bwrap");
    cg::assert_own_scope(parent, "tool server bwrap");
    cg::assert_scoped(parent, "tool server bwrap");
    let line = fs::read(format!("/proc/{parent}/cmdline")).unwrap_or_default();
    let args: Vec<&[u8]> = line.split(|byte| *byte == 0).collect();
    cg::assert_seccomp_argv(&args, "tool server bwrap");
}

/// Host pids parented by the bwrap that mentions `program` in its
/// command line, polled briefly: the stub reports a namespaced pid and
/// runs under a guest argv[0], so only the host parent reveals it.
fn poll_for_bwrap_child(program: &str) -> Vec<u32> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let mut parents = Vec::new();
        let mut children_of = std::collections::HashMap::new();
        let Ok(proc) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        for entry in proc.flatten() {
            let name = entry.file_name();
            let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
                continue;
            };
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            if let Some(ppid) = stat
                .split_whitespace()
                .nth(3)
                .and_then(|ppid| ppid.parse::<u32>().ok())
            {
                children_of.entry(ppid).or_insert_with(Vec::new).push(pid);
            }
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            if comm_of(pid) == "bwrap" && String::from_utf8_lossy(&line).contains(program) {
                parents.push(pid);
            }
        }
        // Descend past bwrap-commed middlemen (the pid-namespace
        // init): the payload is the first non-bwrap descendant.
        let mut frontier: Vec<u32> = parents
            .iter()
            .flat_map(|parent| children_of.get(parent).cloned().unwrap_or_default())
            .collect();
        for _ in 0..5 {
            let mut next = Vec::new();
            let mut descended = false;
            for pid in frontier {
                if comm_of(pid) == "bwrap" {
                    descended = true;
                    next.extend(children_of.get(&pid).cloned().unwrap_or_default());
                } else {
                    next.push(pid);
                }
            }
            frontier = next;
            if !descended {
                break;
            }
        }
        frontier.sort_unstable();
        frontier.dedup();
        let found = frontier;
        if !found.is_empty() || std::time::Instant::now() >= end {
            return found;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Needs the `test-runtime` hooks in the driven builders (the usage
/// sandbox resolves its re-entry helper from
/// `WEFTON_TEST_SELF_EXECUTABLE` only then; without them the helper is
/// the test binary, which owns no re-entry dispatch and exits 101), so
/// the test exists only with it.
#[cfg(feature = "test-runtime")]
#[test]
#[allow(unsafe_code)]
fn real_iso_sandbox_limits_usage_query_runs_in_a_scoped_sandbox() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("usage query") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    // The usage source shares the host network, so on a scoping kernel its
    // guest runs behind the Landlock helper: the helper must be the wefton
    // binary (which answers the re-entry), never this test binary (which
    // owns no re-entry dispatch and exits 101 on the flag).
    // SAFETY: nextest isolates tests in separate processes.
    unsafe {
        std::env::set_var("WEFTON_TEST_SELF_EXECUTABLE", env!("CARGO_BIN_EXE_wefton"));
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let stub = root.join("usage-target");
    fs::write(&stub, STUB_SLEEP).unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let process = std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    // The usage source starts the installed program, so the query holds
    // the install's shared lock: the backend names the data folder and
    // the request names the digest, like production does.
    let backend = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend::new(process)
        .with_preflight_executable(PathBuf::from("/usr/bin/bwrap"))
        .with_usage_data_dir(root.clone());
    let digest = {
        use sha2::Digest;
        let bytes = fs::read(&stub).unwrap();
        let hex: String = sha2::Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("sha256:{hex}")
    };
    let request = wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest {
        project_id: "proj_test".into(),
        runtime_id: "test.runtime".into(),
        launch_context_ref: "wefton-usage-launch:test".into(),
        effective_os_identity: "uid:1000".into(),
        executable: stub.to_string_lossy().into_owned(),
        args: Vec::new(),
        stdin: Vec::new(),
        credential_reference: None,
        access_requirements: vec!["isolated-usage-query".into()],
        timeout_ms: 15_000,
        until: None,
        executable_digest: Some(digest),
        turn: None,
    };
    let worker = std::thread::spawn(move || backend.run_usage_query(&request));
    let found = cg::poll_for_cmdline(root.to_string_lossy().as_ref(), Duration::from_secs(10));
    assert!(!found.is_empty(), "the usage target never appeared");
    for pid in &found {
        // The bwrap parent carries the stub path in its --ro-bind; the
        // target itself runs at the fixed guest path. Either way the
        // cgroup must be a scoped one with limits, and the bwrap
        // parent must carry the filter.
        cg::assert_own_scope(*pid, "usage query");
        cg::assert_scoped(*pid, "usage query");
        let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let args: Vec<&[u8]> = line.split(|byte| *byte == 0).collect();
        cg::assert_seccomp_argv(&args, "usage query");
    }
    let out = worker.join().unwrap();
    assert!(out.is_ok(), "the scoped query still answers: {out:?}");
}

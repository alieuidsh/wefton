//! `mcp-server` through the installed program, as a person, the leader and a
//! worker. Nothing is started.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use wefton_state_ports::store::{InsertRecord, StorePort as _};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000abc";
const LEADER: &str = "agent_00000000000000000000000000000001";
const WORKER: &str = "agent_00000000000000000000000000000002";

struct Rig {
    dir: tempfile::TempDir,
    program: PathBuf,
}

fn insert(dir: PathBuf, collection: &str, id: &str, value: &str) {
    let fields = match wefton_storage::st_state_files::parse_json_text(value).unwrap() {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => unreachable!(),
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
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project = data.join("projects").join(PROJECT);
        fs::create_dir_all(data.join("locks")).unwrap();
        fs::create_dir_all(project.join("locks")).unwrap();
        insert(
            data.clone(),
            "projects",
            PROJECT,
            r#"{"name":"demo","createdAt":"2025-01-01T00:00:00.000Z"}"#,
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
        let program = dir.path().join("tool-server");
        fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let rig = Self { dir, program };
        let out = rig.run(
            None,
            &[
                "leader",
                "acquire",
                "--project",
                PROJECT,
                "--actor",
                "human:owner",
                "--agent",
                LEADER,
            ],
        );
        assert!(out.status.success(), "{}", text(&out));
        rig
    }

    fn command(&self, agent: Option<&str>) -> Command {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        for name in [
            "WEFTON_AGENT",
            "WEFTON_AGENT_ID",
            "WEFTON_PRINCIPAL",
            "META_API_KEY",
        ] {
            command.env_remove(name);
        }
        if let Some(agent) = agent {
            command.env("WEFTON_AGENT_ID", agent);
        }
        command
    }

    fn run(&self, agent: Option<&str>, args: &[&str]) -> Output {
        self.command(agent)
            .args(args)
            .arg("--data-dir")
            .arg(self.dir.path().join("data"))
            .output()
            .unwrap()
    }

    fn propose(&self, actor: &str, name: &str, extra: &[&str]) -> Output {
        let agent = actor.strip_prefix("agent:");
        let mut args = vec![
            "mcp-server",
            "propose",
            "--json",
            "--project",
            "demo",
            "--actor",
            actor,
            "--name",
            name,
            "--purpose",
            "read tickets",
        ];
        args.extend_from_slice(extra);
        self.run(agent, &args)
    }

    fn propose_program(&self, actor: &str, name: &str) -> String {
        self.propose_json(actor, name, &[])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn propose_json(&self, actor: &str, name: &str, extra: &[&str]) -> serde_json::Value {
        let program = self.program.to_str().unwrap().to_owned();
        let mut flags = vec![
            "--transport",
            "stdio",
            "--command",
            program.as_str(),
            "--tool",
            "read",
            "--env",
            "TICKET_TOKEN",
        ];
        flags.extend_from_slice(extra);
        let out = self.propose(actor, name, &flags);
        assert!(out.status.success(), "{}", text(&out));
        json(&out)
    }

    fn decide(&self, id: &str, principal: &str) -> Output {
        self.run(
            principal.strip_prefix("agent:"),
            &[
                "mcp-server",
                "decide",
                id,
                "--approve",
                "--json",
                "--principal",
                principal,
            ],
        )
    }

    fn list(&self) -> serde_json::Value {
        let out = self.run(None, &["mcp-server", "list", "--json", "--project", "demo"]);
        assert!(out.status.success(), "{}", text(&out));
        json(&out)
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("not JSON: {}", text(out)))
}

fn refused(out: &Output, reason: &str) {
    assert!(!out.status.success(), "accepted: {}", text(out));
    assert!(text(out).contains(reason), "{reason}: {}", text(out));
}

#[test]
fn a_leader_proposes_and_another_person_approves() {
    let rig = Rig::new();
    let leader = format!("agent:{LEADER}");
    let id = rig.propose_program(&leader, "tickets");
    assert_eq!(rig.list()[0]["decision"], "PENDING");
    refused(&rig.decide(&id, &leader), "own proposal");
    // The leader's own process cannot speak as a person either.
    let out = rig.run(
        Some(LEADER),
        &[
            "mcp-server",
            "decide",
            &id,
            "--approve",
            "--principal",
            "human:owner",
        ],
    );
    refused(&out, "mcp_server_person_only");
    let out = rig.decide(&id, "human:owner");
    assert!(out.status.success(), "{}", text(&out));
    let listed = rig.list();
    assert_eq!(listed[0]["decision"], "APPROVED");
    assert_eq!(
        listed[0]["resolvedCommand"],
        rig.program.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(listed[0]["commandDigest"].as_str().unwrap().len(), 64);
    assert_eq!(listed[0]["envNames"][0], "TICKET_TOKEN");

    // A change is a new proposal; one approved server per name.
    let second = rig.propose_program("human:owner", "tickets");
    assert_ne!(second, id);
    refused(&rig.decide(&second, "human:owner"), "approved already");
    let out = rig.run(
        None,
        &[
            "mcp-server",
            "revoke",
            &id,
            "--json",
            "--principal",
            "human:owner",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(rig.decide(&second, "human:owner").status.success());
}

#[test]
fn network_is_none_unless_full_is_written_and_list_and_approval_show_it() {
    let rig = Rig::new();
    let quiet = rig.propose_json("human:owner", "quiet", &[]);
    assert_eq!(quiet["network"], "none", "{quiet}");
    let loud = rig.propose_json("human:owner", "loud", &["--network", "full"]);
    assert_eq!(loud["network"], "full", "{loud}");
    let listed = rig.list();
    let by_name = |name: &str| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("{name} is not listed: {listed}"))
            .clone()
    };
    assert_eq!(by_name("quiet")["network"], "none", "{listed}");
    assert_eq!(by_name("loud")["network"], "full", "{listed}");
    let decided = json(&rig.decide(quiet["id"].as_str().unwrap(), "human:owner"));
    assert_eq!(decided["network"], "none", "{decided}");
    let decided = json(&rig.decide(loud["id"].as_str().unwrap(), "human:owner"));
    assert_eq!(decided["network"], "full", "{decided}");
}

#[test]
fn reach_says_network_full_shares_this_machines_network() {
    let rig = Rig::new();
    let loud = rig.propose_json("human:owner", "loud", &["--network", "full"]);
    let reach = loud["reach"].as_str().unwrap();
    assert!(
        reach.contains("shares this machine's network: internet and local services"),
        "{reach}"
    );
    assert!(
        reach.contains("共用這台機器的網路：網際網路和本地服務"),
        "{reach}"
    );
    let quiet = rig.propose_json("human:owner", "quiet", &[]);
    let reach = quiet["reach"].as_str().unwrap();
    assert!(
        reach.contains("no network") && reach.contains("沒有網路"),
        "{reach}"
    );
}

#[test]
fn deny_then_approve_of_one_name() {
    let rig = Rig::new();
    let id = rig.propose_program("human:owner", "tickets");
    let out = rig.run(
        None,
        &[
            "mcp-server",
            "decide",
            &id,
            "--deny",
            "--json",
            "--principal",
            "human:owner",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let second = rig.propose_program("human:owner", "tickets");
    let out = rig.decide(&second, "human:owner");
    assert!(out.status.success(), "{}", text(&out));
    let listed = rig.list();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == second && item["decision"] == "APPROVED"),
        "{listed}"
    );
}

#[test]
fn a_worker_gets_nothing() {
    let rig = Rig::new();
    let worker = format!("agent:{WORKER}");
    let program = rig.program.to_str().unwrap();
    let out = rig.propose(
        &worker,
        "tickets",
        &["--transport", "stdio", "--command", program],
    );
    refused(&out, "needs the project leader");
    let id = rig.propose_program("human:owner", "tickets");
    assert!(!rig.decide(&id, &worker).status.success());
    let out = rig.run(Some(WORKER), &["mcp-server", "list", "--project", "demo"]);
    refused(&out, "not_leader");
    assert_eq!(rig.list()[0]["decision"], "PENDING");
}

#[test]
fn a_proposal_outside_the_limits_names_the_field() {
    let rig = Rig::new();
    let program = rig.program.to_str().unwrap().to_owned();
    let long = "x".repeat(600);
    let stdio = |command: &str, args: &[&str]| {
        let mut extra = vec!["--transport", "stdio", "--command", command];
        let args: Vec<String> = args.iter().map(|arg| format!("--arg={arg}")).collect();
        extra.extend(args.iter().map(String::as_str));
        rig.propose("human:owner", "tickets", &extra)
    };
    refused(&stdio("node server.js", &[]), "command");
    refused(&stdio("./server", &[]), "absolute path");
    refused(&stdio("sh", &["-c", "node server.js"]), "shell");
    refused(&stdio(&program, &[&long]), "args");
    refused(&stdio(&program, &["--api-key", "abc123"]), "secret");
    refused(&stdio(&program, &["a\u{1b}[2Jb"]), "args");
    for env in ["PATH", "HOME", "LD_PRELOAD", "WEFTON_AGENT"] {
        let out = rig.propose(
            "human:owner",
            "tickets",
            &["--transport", "stdio", "--command", &program, "--env", env],
        );
        refused(&out, "envNames");
    }
    let http = |url: &str| {
        rig.propose(
            "human:owner",
            "tickets",
            &["--transport", "http", "--url", url],
        )
    };
    refused(&http("https://me:pw@example.test/mcp"), "password");
    refused(&http("http://example.test/mcp"), "url");
    for name in ["wefton", "wefton-find", "Bad Name"] {
        let out = rig.propose(
            "human:owner",
            name,
            &["--transport", "stdio", "--command", &program],
        );
        refused(&out, "name");
    }
    assert_eq!(rig.list().as_array().unwrap().len(), 0);
}

#[test]
fn the_tool_server_lists_and_serves_the_command() {
    let rig = Rig::new();
    rig.propose_program("human:owner", "tickets");
    let mut child = rig
        .command(None)
        .args(["mcp", "--mcp-surface", "legacy", "--data-dir"])
        .arg(rig.dir.path().join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"mcp-server","arguments":{{"args":["list","--json","--project","demo"]}}}}}}"#
    )
    .unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    let replies: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        replies[0]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "mcp-server"),
        "{}",
        replies[0]
    );
    assert_eq!(replies[1]["result"]["isError"], false, "{}", replies[1]);
    assert!(replies[1].to_string().contains("tickets"));
}

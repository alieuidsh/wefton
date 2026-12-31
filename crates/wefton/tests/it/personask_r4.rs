//! The gate stands at the write, not at the words.
//! Every spelling of the person-only ceiling (`usage.extra_spend_cents`)
//! — dotted, nested JSON object, dotted null, whole-section null — over
//! real MCP calls on both surfaces and through a batch file: refused,
//! and the project record is unchanged byte for byte. The same spellings typed
//! by a person on the host work.
#![cfg(all(debug_assertions, target_os = "linux"))]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

/// One tools/call round trip against a `wefton mcp` server on the
/// given surface, unbound and outside every sandbox: exactly what an
/// MCP client can send.
pub(super) fn mcp_call(
    surface: &str,
    server_dir: &std::path::Path,
    tool: &str,
    args: &[&str],
) -> serde_json::Value {
    std::fs::create_dir_all(server_dir).unwrap();
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .args(["mcp", "--data-dir"])
        .arg(server_dir)
        .args(["--mcp-surface", surface])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in ["WEFTON_AGENT", "WEFTON_AGENT_ID", "WEFTON_PRINCIPAL"] {
        command.env_remove(name);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        if let Some(Ok(line)) = BufReader::new(output.take(4 * 1024 * 1024)).lines().next() {
            let _ = send.send(serde_json::from_str::<serde_json::Value>(&line).unwrap());
        }
    });
    let frame = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":tool,"arguments":{"args":args}}});
    writeln!(input, "{frame}").unwrap();
    let reply = receive.recv_timeout(Duration::from_secs(120));
    drop(input);
    assert!(child.id() > 1);
    let _ = child.kill();
    let _ = child.wait();
    reply.expect("the MCP server answers the call")
}

struct HostProject {
    _tmp: tempfile::TempDir,
    data: std::path::PathBuf,
    id: String,
}

/// A project on the host, opened by the person, with a seated leader
/// agent for the batch leg. Returns the temp root, data dir, and id.
fn host_project() -> HostProject {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = wefton_testkit::git::command()
            .current_dir(&repo)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&["add", "one.txt"]);
    git(&["commit", "-qm", "one"]);
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        wefton_testkit::exec_fixture::write_executable(
            &bin.join(name),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "n01_project_open_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "sandbox init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let roots = data.join("sandbox/approved-roots.json");
    std::fs::write(&roots, serde_json::json!({"write": [root]}).to_string()).unwrap();
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
    let run = |args: &[&str]| {
        crate::harness::ext::wefton_command()
            .current_dir(&repo)
            .env_remove("WEFTON_AGENT_ID")
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .output()
            .unwrap()
    };
    let open = run(&[
        "project",
        "open",
        "--repo",
        repo.to_str().unwrap(),
        "--actor",
        "human:test",
    ]);
    assert!(
        open.status.success(),
        "open: {}",
        String::from_utf8_lossy(&open.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    let id = report["id"].as_str().unwrap().to_owned();
    let spawn = run(&[
        "agent",
        "spawn",
        "--name",
        "lead1",
        "--role",
        "leader",
        "--seat",
        "--project",
        &id,
        "--actor",
        "human:test",
    ]);
    assert!(
        spawn.status.success(),
        "spawn: {}",
        String::from_utf8_lossy(&spawn.stderr)
    );
    let acquire = run(&[
        "leader",
        "acquire",
        "--agent",
        "lead1",
        "--project",
        &id,
        "--actor",
        "human:test",
        "--ttl",
        "3600",
    ]);
    assert!(
        acquire.status.success(),
        "acquire: {}",
        String::from_utf8_lossy(&acquire.stderr)
    );
    HostProject {
        _tmp: tmp,
        data,
        id,
    }
}

// Equal effective limits can hide a rewritten record. Compare the project
// row too, excluding unrelated records such as batch receipts.
fn limits_snapshot(data: &std::path::Path, id: &str) -> (Vec<u8>, i64, Vec<u8>, i64) {
    let shown = limits_show(data, id);
    let db = rusqlite::Connection::open_with_flags(
        data.join("wefton.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.query_row(
        "SELECT version, CAST(body AS BLOB), protected_pending FROM records
         WHERE collection='projects' AND id=?1 AND length(CAST(body AS BLOB)) <= 1048576",
        [id],
        |row| Ok((shown, row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

/// The effective limits through the product read path.
fn limits_show(data: &std::path::Path, id: &str) -> Vec<u8> {
    let output = crate::harness::ext::wefton_command()
        .env_remove("WEFTON_AGENT_ID")
        .arg("project")
        .arg("limits")
        .arg("show")
        .arg("--project")
        .arg(id)
        .arg("--data-dir")
        .arg(data)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "show: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// Every spelling of the person-only ceiling.
fn spellings() -> Vec<String> {
    vec![
        "usage.extra_spend_cents=99999".to_owned(),
        r#"usage={"extra_spend_cents":99999}"#.to_owned(),
        "usage.extra_spend_cents=null".to_owned(),
        "usage=null".to_owned(),
    ]
}

/// the failure, both MCP surfaces, every spelling: a made-up `--actor
/// human:x` is refused at the person gate and the store is unchanged
/// byte for byte.
#[test]
fn real_iso_personask_r4_mcp_extra_spend_refused_both_surfaces_every_spelling() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    // One spelling per project: `usage=null` also clears siblings, so
    // legs must not share a store.
    for surface in ["v1", "legacy"] {
        for spelling in spellings() {
            let project = host_project();
            let before = limits_snapshot(&project.data, &project.id);
            let reply = mcp_call(
                surface,
                &project.data,
                "project",
                &[
                    "limits",
                    "set",
                    &spelling,
                    "--project",
                    &project.id,
                    "--actor",
                    "human:made-up",
                ],
            );
            let text = reply.to_string();
            assert!(
                text.contains("usage_extra_spend_human_required"),
                "{surface} {spelling}: a made-up person over MCP is refused: {text}"
            );
            assert_eq!(
                limits_snapshot(&project.data, &project.id),
                before,
                "{surface} {spelling}: the refused write stores nothing"
            );
        }
    }
}

/// the failure through a batch file, as the seated leader: the leader passes
/// the top authority but mints no person, so the nested spelling is
/// refused at the write and the project record is unchanged byte for byte.
#[test]
fn real_iso_personask_r4_batch_extra_spend_refused_for_the_leader() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = host_project();
    let leader = {
        let output = crate::harness::ext::wefton_command()
            .env_remove("WEFTON_AGENT_ID")
            .args(["leader", "status", "--project", &project.id, "--json"])
            .arg("--data-dir")
            .arg(&project.data)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let status: serde_json::Value = serde_json::from_str(&stdout)
            .or_else(|_| {
                serde_json::from_str(stdout.trim_end().rsplit('\n').next().unwrap_or_default())
            })
            .expect("leader status json");
        status["holderAgentId"].as_str().unwrap().to_owned()
    };
    for (leg, spelling) in [
        r#"usage={"extra_spend_cents":99999}"#.to_owned(),
        "usage.extra_spend_cents=null".to_owned(),
    ]
    .into_iter()
    .enumerate()
    {
        let before = limits_snapshot(&project.data, &project.id);
        let ops = project.data.join(format!("ops-{leg}.jsonl"));
        std::fs::write(
            &ops,
            serde_json::json!({"cmd": ["project", "limits", "set", spelling, "--project", project.id, "--actor", format!("agent:{leader}")]}).to_string() + "\n",
        )
        .unwrap();
        let output = crate::harness::ext::wefton_command()
            .env_remove("WEFTON_AGENT_ID")
            .arg("batch")
            .arg("--file")
            .arg(&ops)
            .arg("--request-id")
            .arg(format!("psk-r4-{leg}"))
            .arg("--json")
            .arg("--data-dir")
            .arg(&project.data)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("usage_extra_spend_human_required"),
            "{spelling}: the leader's batch write is refused: {text}"
        );
        assert_eq!(
            limits_snapshot(&project.data, &project.id),
            before,
            "{spelling}: the refused batch write stores nothing"
        );
    }
}

/// the failure: `setup fetch` over MCP is refused before the data folder is
/// touched. V1 does not offer setup; legacy reaches the person gate.
#[test]
fn real_iso_personask_r4_mcp_fetch_refused() {
    for surface in ["v1", "legacy"] {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        let reply = mcp_call(
            surface,
            &server,
            "setup",
            &["fetch", "--runtime", "openai.codex"],
        );
        let text = reply.to_string();
        let refused = match surface {
            "v1" => "tool_not_allowed_for_role",
            _ => "setup_person_only",
        };
        assert!(
            text.contains(refused),
            "{surface}: MCP fetch is refused: {text}"
        );
        assert!(
            !server.join("wefton.db").exists(),
            "{surface}: the refused fetch writes nothing"
        );
    }
}

/// the failure: changing a committed setup answer over MCP is refused and the
/// file is unchanged byte for byte. V1 does not offer setup; legacy
/// reaches the person gate at the write.
#[test]
fn real_iso_personask_r4_mcp_one_answer_refused_and_unchanged() {
    for surface in ["v1", "legacy"] {
        for extra in [&[] as &[&str], &["--actor", "human:made-up"] as &[&str]] {
            let tmp = tempfile::tempdir().unwrap();
            let server = tmp.path().join("server");
            std::fs::create_dir(&server).unwrap();
            let context = serde_json::json!({
                "installed_command": "/usr/bin/wefton",
                "dataDir": server,
                "answers": {"runtime": "openai.codex", "variant": "plain", "review": "on"},
            });
            std::fs::write(server.join("context.json"), context.to_string()).unwrap();
            let before = std::fs::read(server.join("context.json")).unwrap();
            let mut args = vec!["--variant", "desktop", "--confirm"];
            args.extend_from_slice(extra);
            let reply = mcp_call(surface, &server, "setup", &args);
            let text = reply.to_string();
            let refused = match surface {
                "v1" => "tool_not_allowed_for_role",
                _ => "setup_person_only",
            };
            assert!(
                text.contains(refused),
                "{surface} {extra:?}: MCP one-answer change is refused: {text}"
            );
            assert_eq!(
                std::fs::read(server.join("context.json")).unwrap(),
                before,
                "{surface} {extra:?}: the refused change writes nothing"
            );
        }
    }
}

/// the failure: `setup --operation skills-copy` over MCP is refused before it
/// copies anything. V1 does not offer setup; legacy reaches the
/// person gate.
#[test]
fn real_iso_personask_r4_mcp_operation_copy_refused() {
    for surface in ["v1", "legacy"] {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        let reply = mcp_call(
            surface,
            &server,
            "setup",
            &[
                "--operation",
                "skills-copy",
                "--target",
                "member",
                "--confirmed",
            ],
        );
        let text = reply.to_string();
        let refused = match surface {
            "v1" => "tool_not_allowed_for_role",
            _ => "setup_person_only",
        };
        assert!(
            text.contains(refused),
            "{surface}: MCP operation copy is refused: {text}"
        );
    }
}

/// the failure, legacy surface: removing a community runtime with a made-up
/// `--actor human:x` is refused at the person gate. (`runtime` is not
/// offered on V1.)
#[test]
fn real_iso_personask_r4_mcp_community_remove_fake_actor_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let server = tmp.path().join("server");
    let reply = mcp_call(
        "legacy",
        &server,
        "runtime",
        &[
            "community",
            "remove",
            "--runtime",
            "unverified.demo",
            "--actor",
            "human:made-up",
        ],
    );
    let text = reply.to_string();
    assert!(
        text.contains("human_required"),
        "a made-up person over MCP removes nothing: {text}"
    );
}

/// `agent lead` is not offered on either MCP surface (`project open`
/// takes the lead instead): a made-up `--actor human:x` reaches no
/// seat that way on either surface. (The person arm that stays live,
/// open-time auto-takeover, answers the one person question; its
/// unit tests live with `n01_lead`.)
#[test]
fn real_iso_personask_r4_mcp_lead_fake_actor_refused() {
    for surface in ["v1", "legacy"] {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        let reply = mcp_call(
            surface,
            &server,
            "agent",
            &[
                "lead",
                "--project",
                "proj_missing",
                "--agent",
                "nobody",
                "--actor",
                "human:made-up",
            ],
        );
        let text = reply.to_string();
        assert!(
            text.contains("unknown agent subcommand"),
            "{surface}: a made-up person over MCP takes no seat: {text}"
        );
    }
}

/// The same spellings typed by a person on the host work: set by the
/// dotted spelling, change by nested JSON, clear by null.
#[test]
fn real_iso_personask_r4_person_sets_extra_spend_every_spelling() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = host_project();
    let set = |spelling: &str| {
        let output = crate::harness::ext::wefton_command()
            .env_remove("WEFTON_AGENT_ID")
            .args([
                "project",
                "limits",
                "set",
                spelling,
                "--project",
                &project.id,
                "--actor",
                "human:test",
            ])
            .arg("--data-dir")
            .arg(&project.data)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{spelling}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let ceiling = || {
        let shown = limits_show(&project.data, &project.id);
        let limits: serde_json::Value = serde_json::from_slice(&shown).unwrap();
        limits["usage"]["extra_spend_cents"].clone()
    };
    set("usage.extra_spend_cents=250");
    assert_eq!(ceiling(), serde_json::json!(250));
    set(r#"usage={"extra_spend_cents":99999}"#);
    assert_eq!(ceiling(), serde_json::json!(99999));
    set("usage=null");
    assert!(ceiling().is_null(), "cleared section: {}", ceiling());
    set("usage.extra_spend_cents=250");
    set("usage.extra_spend_cents=null");
    assert!(ceiling().is_null(), "cleared: {}", ceiling());
}

#[test]
fn real_iso_personask_mcp_exhaustion_switch_requires_person() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = host_project();
    let before = limits_snapshot(&project.data, &project.id);
    for surface in ["legacy", "v1"] {
        let reply = mcp_call(
            surface,
            &project.data,
            "project",
            &[
                "limits",
                "set",
                "usage.block_on_exhausted=false",
                "--project",
                &project.id,
                "--actor",
                "human:made-up",
            ],
        );
        assert!(
            reply
                .to_string()
                .contains("usage_extra_spend_human_required"),
            "{surface}: {reply}"
        );
        assert_eq!(limits_snapshot(&project.data, &project.id), before);
    }
}

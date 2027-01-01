//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::path::Path;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT_A: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PROJECT_B: &str = "project_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const AGENT_A1: &str = "agent_a1000000000000000000000000000001";
const AGENT_A2: &str = "agent_a2000000000000000000000000000002";
const AGENT_B1: &str = "agent_b1000000000000000000000000000003";

fn real_state(root: &Path) -> wefton_storage::st_store::StorageStatePorts {
    use wefton_storage::{
        st_audit_log::{AuditLogOptions, open_audit_log},
        st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    };
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root.to_owned(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 8 * 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: std::time::Duration::from_secs(10),
        max_segment_bytes: 1024 * 1024,
    });
    storage_state_ports(store, audit, Box::new(fs), Box::new(credentials))
}

fn seed_projects(data: &Path, max_entries_a: Option<u64>) {
    seed_with_caps(data, max_entries_a, None);
}

fn seed_with_caps(data: &Path, max_entries_a: Option<u64>, total: Option<u64>) {
    std::fs::create_dir_all(data.join("locks")).unwrap();
    let state = real_state(data);
    let mut fields_a = BTreeMap::new();
    fields_a.insert("name".into(), JsonValue::String("alpha".into()));
    if let Some(cap) = max_entries_a {
        let mut caps = BTreeMap::from([(
            "max_entries".into(),
            JsonValue::Number(JsonNumber::Unsigned(cap)),
        )]);
        if let Some(total) = total {
            caps.insert(
                "max_total_bytes".into(),
                JsonValue::Number(JsonNumber::Unsigned(total)),
            );
        }
        let policy = JsonValue::Object(BTreeMap::from([(
            "limits".into(),
            JsonValue::Object(BTreeMap::from([(
                "project_memory".into(),
                JsonValue::Object(caps),
            )])),
        )]));
        fields_a.insert("policy".into(), policy);
    }
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT_A.into(),
                fields: fields_a,
            },
        )
        .unwrap();
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT_B.into(),
                fields: BTreeMap::from([("name".into(), JsonValue::String("beta".into()))]),
            },
        )
        .unwrap();

    for (agent_id, project_id, role) in [
        (AGENT_A1, PROJECT_A, "worker"),
        (AGENT_A2, PROJECT_A, "reviewer"),
        (AGENT_B1, PROJECT_B, "worker"),
    ] {
        let fields = BTreeMap::from([
            ("projectId".into(), JsonValue::String(project_id.into())),
            ("name".into(), JsonValue::String(agent_id.into())),
            ("role".into(), JsonValue::String(role.into())),
            ("status".into(), JsonValue::String("IDLE".into())),
        ]);
        state
            .project_store(project_id)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: agent_id.into(),
                    fields,
                },
            )
            .unwrap();
    }
}

fn run_cli(home: &Path, data: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.args(args)
        .args(["--data-dir", data.to_str().unwrap()])
        .env("HOME", home)
        .env("WEFTON_LANG", "en")
        .env_remove("WEFTON_DATA_DIR")
        .env_remove("WEFTON_ACTOR")
        .env_remove("WEFTON_PROJECT");
    cmd.output().expect("spawn wefton")
}

fn run_json(home: &Path, data: &Path, args: &[&str]) -> serde_json::Value {
    let out = run_cli(home, data, args);
    assert!(
        out.status.success(),
        "wefton {args:?} failed (code {:?}): stdout={} stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "wefton {args:?} did not emit valid JSON: {e}; stdout={}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

#[cfg(target_os = "linux")]
fn run_worker_channel_host(
    data: &Path,
    channel_project: &str,
    channel_agent: &str,
    worker_args: &[&str],
) -> (bool, Vec<u8>) {
    // The host always carries the session's bound role (these channel
    // callers are workers); a role-less call is refused.
    let scope = wefton::worker_serve::WorkerScope {
        root: data.to_str().unwrap().to_owned(),
        project: channel_project.to_owned(),
        agent: channel_agent.to_owned(),
        role: "worker".to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = worker_args.iter().map(|word| (*word).to_owned()).collect();
    wefton::worker_serve::serve_admitted_request(&scope, &args)
}

#[test]
fn spec_pm09_cli_add_list_remove_actor_trust_redaction_and_worker_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    seed_projects(&data, None);

    // Host CLI takes actor from authenticated OS caller; --actor flag is refused.
    let spoof_actor = run_cli(
        &home,
        &data,
        &[
            "project",
            "memory",
            "add",
            "--project",
            PROJECT_A,
            "--actor",
            "human:spoofed",
            "--text",
            "should be refused",
        ],
    );
    assert!(
        !spoof_actor.status.success(),
        "host CLI must refuse caller-supplied --actor"
    );

    // Unknown flag redaction: untrusted flag text must NEVER be echoed in diagnostics.
    let unknown_flag = run_cli(
        &home,
        &data,
        &["project", "memory", "list", "--sentinelcredential777"],
    );
    assert_eq!(unknown_flag.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&unknown_flag.stderr);
    assert!(
        !stderr.contains("sentinelcredential777"),
        "diagnostic leaked untrusted flag text: {stderr}"
    );

    // Host adds a shared memory entry to project A without --actor; author comes from OS caller.
    let added = run_json(
        &home,
        &data,
        &[
            "project",
            "memory",
            "add",
            "--project",
            PROJECT_A,
            "--text",
            "Use snake_case for SQL columns and run cargo fmt before handoff.",
            "--json",
        ],
    );
    let entry_id = added["entry"]["id"]
        .as_str()
        .expect("add response carries entry.id")
        .to_string();
    let host_author = added["entry"]["author"].as_str().unwrap_or_default();
    assert!(
        host_author.starts_with("human:"),
        "host add author must be authenticated human caller, got {host_author}"
    );

    // Sandboxed worker channel routes on Linux.
    #[cfg(target_os = "linux")]
    {
        // 1. Worker A1 reads project A memory list and L2 page through the worker channel.
        let (ran, w_list) = run_worker_channel_host(
            &data,
            PROJECT_A,
            AGENT_A1,
            &["project", "memory", "list", "--json"],
        );
        assert!(
            ran,
            "worker list failed: {}",
            String::from_utf8_lossy(&w_list)
        );
        let w_list_json: serde_json::Value = serde_json::from_slice(&w_list).unwrap();
        assert_eq!(w_list_json["count"].as_u64(), Some(1));

        let (ran, w_l2) = run_worker_channel_host(
            &data,
            PROJECT_A,
            AGENT_A1,
            &["context", "show", "--memory", "--project", PROJECT_A],
        );
        assert!(
            ran,
            "worker L2 memory page failed: {}",
            String::from_utf8_lossy(&w_l2)
        );
        let w_l2_text = String::from_utf8(w_l2).unwrap();
        assert!(w_l2_text.contains("Use snake_case for SQL columns"));

        // 2. Worker A1 adds a memory entry through the worker channel; actor is channel agent,
        //    and secrets are scrubbed.
        let secret = "sk\x2dmemory-secret-sentinel-77889900";
        let (ran, w_add) = run_worker_channel_host(
            &data,
            PROJECT_A,
            AGENT_A1,
            &[
                "project",
                "memory",
                "add",
                "--text",
                &format!("Staging endpoint rejects api_key={secret} on retry"),
                "--json",
            ],
        );
        assert!(
            ran,
            "worker add failed: {}",
            String::from_utf8_lossy(&w_add)
        );
        let w_add_json: serde_json::Value = serde_json::from_slice(&w_add).unwrap();
        assert_eq!(
            w_add_json["entry"]["author"].as_str(),
            Some(format!("agent:{AGENT_A1}").as_str())
        );
        let agent_text = w_add_json["entry"]["text"].as_str().unwrap_or_default();
        assert!(!agent_text.contains(secret), "leaked secret: {agent_text}");
        assert!(agent_text.contains("Staging endpoint rejects"));

        // 3. Worker mode refuses --actor, cross-project list/L2/add, and remove (host-only).
        for bad_args in [
            vec![
                "project",
                "memory",
                "add",
                "--actor",
                "human:lead",
                "--text",
                "spoof",
            ],
            vec!["project", "memory", "list", "--project", PROJECT_B],
            vec!["context", "show", "--memory", "--project", PROJECT_B],
            vec![
                "project",
                "memory",
                "add",
                "--project",
                PROJECT_B,
                "--text",
                "cross project write",
            ],
            vec!["project", "memory", "remove", &entry_id],
        ] {
            let (ran, out) = run_worker_channel_host(&data, PROJECT_A, AGENT_A1, &bad_args);
            assert!(
                !ran,
                "worker channel must refuse {bad_args:?}: {}",
                String::from_utf8_lossy(&out)
            );
        }

        // 4. Worker B1 in project B sees ZERO entries from project A.
        let (ran, b_list) = run_worker_channel_host(
            &data,
            PROJECT_B,
            AGENT_B1,
            &["project", "memory", "list", "--json"],
        );
        assert!(ran, "{}", String::from_utf8_lossy(&b_list));
        let b_json: serde_json::Value = serde_json::from_slice(&b_list).unwrap();
        assert_eq!(b_json["count"].as_u64(), Some(0));
    }

    // Fresh host CLI process (restart persistence): list on project A sees entries, B sees 0.
    let list_a = run_json(
        &home,
        &data,
        &[
            "project",
            "memory",
            "list",
            "--project",
            PROJECT_A,
            "--json",
        ],
    );
    let expected_count = if cfg!(target_os = "linux") { 2 } else { 1 };
    assert_eq!(
        list_a["entries"].as_array().unwrap().len(),
        expected_count,
        "list_a={list_a}"
    );

    let list_b = run_json(
        &home,
        &data,
        &[
            "project",
            "memory",
            "list",
            "--project",
            PROJECT_B,
            "--json",
        ],
    );
    assert!(list_b["entries"].as_array().unwrap().is_empty());

    // Remove entry via host CLI (no --actor) and verify removal persists.
    let removed = run_json(
        &home,
        &data,
        &[
            "project",
            "memory",
            "remove",
            &entry_id,
            "--project",
            PROJECT_A,
            "--json",
        ],
    );
    assert_eq!(removed["removed"].as_bool(), Some(true));
    let after_remove = run_json(
        &home,
        &data,
        &[
            "project",
            "memory",
            "list",
            "--project",
            PROJECT_A,
            "--json",
        ],
    );
    assert_eq!(
        after_remove["entries"].as_array().unwrap().len(),
        expected_count - 1
    );
}

#[test]
fn spec_pm09_cap_overflow_prunes_oldest_with_one_audit_line_and_l2_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    seed_projects(&data, Some(3));

    let mut ids = Vec::new();
    for i in 1..=4 {
        let added = run_json(
            &home,
            &data,
            &[
                "project",
                "memory",
                "add",
                "--project",
                PROJECT_A,
                "--text",
                &format!("convention-{i}: {}", "rule ".repeat(80)),
                "--json",
            ],
        );
        ids.push(added["entry"]["id"].as_str().unwrap().to_string());
        if i == 4 {
            let pruned = added["prunedIds"].as_array().expect("prunedIds array");
            assert_eq!(pruned.len(), 1, "expected 1 pruned id: {added}");
            assert_eq!(pruned[0].as_str(), Some(ids[0].as_str()));
        }
    }

    let list = run_json(
        &home,
        &data,
        &[
            "project",
            "memory",
            "list",
            "--project",
            PROJECT_A,
            "--json",
        ],
    );
    let entries = list["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3, "only 3 newest entries kept: {list}");
    assert!(
        !entries
            .iter()
            .any(|e| e["id"].as_str() == Some(ids[0].as_str())),
        "oldest entry must be pruned: {list}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e["id"].as_str() == Some(ids[3].as_str())),
        "newest entry must be kept: {list}"
    );

    let audit_raw = std::fs::read_to_string(data.join("audit.log")).expect("read audit.log");
    let pruned_lines: Vec<&str> = audit_raw
        .lines()
        .filter(|line| line.contains("project.memory.pruned"))
        .collect();
    assert_eq!(
        pruned_lines.len(),
        1,
        "expected exactly 1 prune audit line, got {}: {audit_raw}",
        pruned_lines.len()
    );
    assert!(pruned_lines[0].contains(&ids[0]));

    let page1 = run_cli(
        &home,
        &data,
        &[
            "context",
            "show",
            "--memory",
            "--project",
            PROJECT_A,
            "--max-bytes",
            "600",
        ],
    );
    assert!(
        page1.status.success(),
        "context show --memory failed: {}",
        String::from_utf8_lossy(&page1.stderr)
    );
    assert!(
        page1.stdout.len() <= 600,
        "L2 memory page exceeded 600 B cap: {} B",
        page1.stdout.len()
    );
    let page1_text = String::from_utf8(page1.stdout).unwrap();
    assert!(
        page1_text.contains("--offset") && page1_text.contains("下一頁"),
        "L2 truncated page must carry bilingual next-page hint: {page1_text}"
    );

    let default_page = run_cli(
        &home,
        &data,
        &["context", "show", "--memory", "--project", PROJECT_A],
    );
    assert!(default_page.status.success());
    assert!(default_page.stdout.len() <= 8192);
    let default_text = String::from_utf8(default_page.stdout).unwrap();
    assert!(default_text.contains("convention-2:") && default_text.contains("convention-4:"));
}

#[test]
fn pmg26_memory_redacted_cap() {
    use wefton_projects::project_memory::{MemoryCaller, add_memory, list_memory};
    let tmp = tempfile::tempdir().unwrap();
    seed_with_caps(tmp.path(), Some(10), Some(1024));
    let caller = MemoryCaller::HostOperator("human:tester".into());
    let clock = wefton_process::clock::NativeClock;
    for project in [PROJECT_A, PROJECT_B] {
        let state = real_state(tmp.path());
        let old = add_memory(&state, &clock, project, &caller, "keep")
            .unwrap()
            .entry;
        let before = state.audit().read_tail(20, &mut |_| {}).unwrap().len();
        let result = add_memory(
            &state,
            &clock,
            project,
            &caller,
            &format!("{} pwd=x", "a".repeat(1018)),
        );
        assert_eq!(
            result.unwrap_err().details["reason"],
            JsonValue::String("project_memory_text_invalid".into())
        );
        drop(state);
        let state = real_state(tmp.path());
        assert_eq!(
            list_memory(&state, project, &caller).unwrap(),
            std::slice::from_ref(&old)
        );
        assert_eq!(
            state.audit().read_tail(20, &mut |_| {}).unwrap().len(),
            before
        );
        let valid = add_memory(
            &state,
            &clock,
            project,
            &caller,
            &format!("{} pwd=x", "a".repeat(1016)),
        )
        .unwrap();
        assert_eq!(valid.entry.text.len(), 1024);
        assert_eq!(valid.pruned_ids.contains(&old.id), project == PROJECT_A);
    }
}

fn memory_page_fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    seed_projects(tmp.path(), None);
    let state = real_state(tmp.path());
    let caller = wefton_projects::project_memory::MemoryCaller::HostOperator("human:tester".into());
    for text in ["記憶😀".repeat(90), "second".repeat(70)] {
        wefton_projects::project_memory::add_memory(
            &state,
            &wefton_process::clock::NativeClock,
            PROJECT_A,
            &caller,
            &text,
        )
        .unwrap();
    }
    tmp
}

#[test]
fn pmg26_memory_pages_json() {
    let tmp = memory_page_fixture();
    let root = tmp.path();
    let args = [
        "project",
        "memory",
        "list",
        "--project",
        PROJECT_A,
        "--json",
    ];
    let full = run_json(root, root, &args);
    for flags in [["--max-bytes", "600"], ["--offset", "999999"]] {
        let cmd = [args.as_slice(), &flags].concat();
        let out = run_cli(root, root, &cmd);
        // A refused --json call answers with the refusal object and no memory entry.
        let refusal: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            !out.status.success() && refusal["ok"] == false,
            "{flags:?}: {refusal}"
        );
        assert!(!String::from_utf8_lossy(&out.stdout).contains("second"));
        #[cfg(target_os = "linux")]
        assert!(!run_worker_channel_host(root, PROJECT_A, AGENT_A1, &cmd).0);
    }
    let mut offset = 0;
    for i in 0..2 {
        let next = offset.to_string();
        let cmd = [args.as_slice(), &["--offset", &next, "--max-bytes", "1200"]].concat();
        let out = run_cli(root, root, &cmd);
        assert!(out.status.success() && out.stdout.len() <= 1200);
        let page: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(page["count"], 1);
        assert_eq!(page["entries"][0], full["entries"][i]);
        if i == 0 {
            offset = page["nextOffset"].as_u64().unwrap();
            assert!(offset > 0);
        } else {
            assert!(page["nextOffset"].is_null());
        }
    }
}

#[test]
fn pmg26_memory_pages_plain() {
    let tmp = memory_page_fixture();
    let root = tmp.path();
    for args in [
        ["project", "memory", "list"],
        ["context", "show", "--memory"],
    ] {
        let run = |cap: usize, offset: usize| {
            run_cli(
                root,
                root,
                &[
                    args.as_slice(),
                    &[
                        "--project",
                        PROJECT_A,
                        "--offset",
                        &offset.to_string(),
                        "--max-bytes",
                        &cap.to_string(),
                    ],
                ]
                .concat(),
            )
        };
        for cap in [1, 32] {
            let out = run(cap, 0);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "cap {cap} emitted {} bytes",
                out.stdout.len()
            );
        }
        let full = run(8192, 0).stdout;
        assert!(full.len() > 1200);
        assert_eq!(run(full.len(), 0).stdout, full);
        for cap in [full.len() - 1, 600] {
            let mut offset = 0;
            while offset < full.len() {
                let out = run(cap, offset);
                assert!(out.status.success() && out.stdout.len() <= cap);
                let text = std::str::from_utf8(&out.stdout).unwrap();
                if let Some((body, hint)) = text.split_once("\n[cut;") {
                    assert!(!body.is_empty());
                    assert!(full[offset..].starts_with(body.as_bytes()));
                    offset += body.len();
                    assert!(hint.contains(&format!("--offset {offset}]")));
                } else {
                    assert_eq!(out.stdout, &full[offset..]);
                    break;
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn pmg26_memory_pages_mcp() {
    use std::io::Write;
    use std::process::Stdio;
    let tmp = memory_page_fixture();
    let mut child = crate::harness::ext::wefton_command()
        .args(["mcp", "--data-dir"])
        .arg(tmp.path())
        .env("HOME", tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, flag, n) in [
        (1, "--max-bytes", "600"),
        (2, "--offset", "999999"),
        (3, "--max-bytes", "1200"),
    ] {
        let request = serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"project","arguments":{"args":["memory","list","--project",PROJECT_A,"--json",flag,n]}}});
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let frames: Vec<serde_json::Value> = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(frames.len(), 3);
    for frame in &frames[..2] {
        assert_eq!(frame["result"]["isError"], true, "{frame}");
    }
    let text = frames[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 1200);
    let page: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(page["count"], 1);
}

#[test]
fn memory_json_exact_tail_fits_without_a_continuation() {
    let tmp = memory_page_fixture();
    let root = tmp.path();
    let args = [
        "context",
        "show",
        "--memory",
        "--project",
        PROJECT_A,
        "--json",
    ];
    let full = run_json(root, root, &args);
    let text = full["text"].as_str().unwrap();
    let offset = (text.len() - 110).to_string();
    let tail = [args.as_slice(), &["--offset", &offset]].concat();
    let expected = run_cli(root, root, &tail);
    assert!(expected.status.success());
    let cap = expected.stdout.len().to_string();
    let page = run_cli(
        root,
        root,
        &[tail.as_slice(), &["--max-bytes", &cap]].concat(),
    );
    assert!(page.status.success(), "{page:?}");
    assert_eq!(page.stdout, expected.stdout);
}

#[test]
fn memory_next_command_reads_the_chosen_data_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("chosen data");
    seed_projects(&data, None);
    let note = format!("{}end of note", "地\"\\".repeat(192));
    run_json(
        root,
        &data,
        &[
            "project",
            "memory",
            "add",
            "--project",
            PROJECT_A,
            "--text",
            &note,
            "--json",
        ],
    );
    for command in [
        ["project", "memory", "list"],
        ["context", "show", "--memory"],
    ] {
        let args = [command.as_slice(), &["--project", PROJECT_A]].concat();
        let full = run_cli(root, &data, &args);
        assert!(full.status.success());
        let first = run_cli(
            root,
            &data,
            &[args.as_slice(), &["--max-bytes", "800"]].concat(),
        );
        assert!(first.status.success() && first.stdout.len() <= 800);
        let text = String::from_utf8(first.stdout).unwrap();
        let (body, hint) = text.split_once("\n[cut;").unwrap();
        let replay = hint
            .split_once("wefton context show ")
            .unwrap()
            .1
            .trim_end()
            .strip_suffix(']')
            .unwrap();
        let next = crate::harness::ext::wefton_command()
            .args(["context", "show"])
            .args(shlex::split(replay).unwrap())
            .env("HOME", root)
            .env("WEFTON_DATA_DIR", root)
            .output()
            .unwrap();
        assert!(next.status.success(), "{hint} -> {next:?}");
        assert_eq!(next.stdout, full.stdout[body.len()..]);
    }
    let args = [
        "context",
        "show",
        "--memory",
        "--project",
        PROJECT_A,
        "--json",
        "--max-bytes",
        "800",
    ];
    let out = run_cli(root, &data, &args);
    assert!(out.status.success() && out.stdout.len() <= 800);
    let page: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        page["nextPageHint"]
            .as_str()
            .unwrap()
            .contains("--data-dir")
    );
    #[cfg(target_os = "linux")]
    {
        let (ok, reply) = run_worker_channel_host(&data, PROJECT_A, AGENT_A1, &args);
        assert!(ok && reply.len() <= 800);
        let reply: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        assert!(
            !reply["nextPageHint"]
                .as_str()
                .unwrap()
                .contains("--data-dir")
        );
    }
}

#[test]
fn memory_fair_pruning_cannot_insert_a_note_it_rejected() {
    use wefton_projects::project_memory::{MemoryCaller, add_memory};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_with_caps(root, Some(10), Some(1024));
    let agent = MemoryCaller::ChannelAgent {
        project_id: PROJECT_A.into(),
        agent_id: AGENT_A1.into(),
    };
    add_memory(
        &real_state(root),
        &wefton_process::clock::NativeClock,
        PROJECT_A,
        &agent,
        &"a".repeat(600),
    )
    .unwrap();
    let add = [
        "project",
        "memory",
        "add",
        "--project",
        PROJECT_A,
        "--json",
        "--text",
    ];
    let list = [
        "project",
        "memory",
        "list",
        "--project",
        PROJECT_A,
        "--json",
    ];
    let first = run_json(root, root, &[add.as_slice(), &["small"]].concat());
    let before = run_json(root, root, &list);
    let audit_count = || {
        real_state(root)
            .audit()
            .read_tail(20, &mut |_| {})
            .unwrap()
            .len()
    };
    let events = audit_count();
    let over = "b".repeat(425);
    let too_big = [add.as_slice(), &[over.as_str()]].concat();
    let refusal = run_cli(root, root, &too_big);
    let after = run_json(root, root, &list);
    let bytes: usize = after["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["text"].as_str().unwrap().len())
        .sum();
    assert!(
        bytes <= 1024,
        "stored {bytes} bytes despite the 1024-byte limit"
    );
    assert!(!refusal.status.success());
    assert_eq!(before, after);
    assert_eq!(audit_count(), events);
    let fits = run_json(root, root, &[add.as_slice(), &[&"b".repeat(424)]].concat());
    assert_eq!(fits["prunedIds"], serde_json::json!([first["entry"]["id"]]));
    let kept = run_json(root, root, &list);
    assert_eq!(kept["entries"][0], before["entries"][0]);
    assert_eq!(kept["entries"][1], fits["entry"]);
}

#[test]
fn memory_ambiguous_add_and_remove_never_change_notes() {
    let tmp = memory_page_fixture();
    let root = tmp.path();
    let list = [
        "project",
        "memory",
        "list",
        "--project",
        PROJECT_A,
        "--json",
    ];
    let before = run_json(root, root, &list);
    let id = before["entries"][0]["id"].as_str().unwrap();
    let other = before["entries"][1]["id"].as_str().unwrap();
    for tail in [
        &["add", "--text", "--json"][..],
        &["add", "positional note", "--text", "named note"],
        &["add", "--text", "first", "--text=second"],
        &["remove", id, "--id", other],
        &["remove", id, other],
        &["remove", "--id", id, "--id", other],
    ] {
        let args = [
            &["project", "memory", tail[0], "--project", PROJECT_A],
            &tail[1..],
        ]
        .concat();
        let out = run_cli(root, root, &args);
        assert!(!out.status.success(), "{tail:?} succeeded");
        assert_eq!(run_json(root, root, &list), before);
    }
    let literal = run_json(
        root,
        root,
        &[
            "project",
            "memory",
            "add",
            "--project",
            PROJECT_A,
            "--text=--json",
            "--json",
        ],
    );
    assert_eq!(literal["entry"]["text"], "--json");
}

#[test]
fn memory_note_line_separators_do_not_start_unattributed_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_projects(root, None);
    let note = "one\u{2028}two\u{0085}three\u{2029}four";
    let added = run_json(
        root,
        root,
        &[
            "project",
            "memory",
            "add",
            "--project",
            PROJECT_A,
            "--text",
            note,
            "--json",
        ],
    );
    assert_eq!(added["entry"]["text"], note);
    let out = run_cli(
        root,
        root,
        &["context", "show", "--memory", "--project", PROJECT_A],
    );
    assert!(out.status.success());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("] one two three four\n")
    );
}

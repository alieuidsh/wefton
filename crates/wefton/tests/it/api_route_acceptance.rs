//! ACCEPTANCE: `api-route` through the installed program against local servers.
#![cfg(target_os = "linux")]

#[cfg(feature = "test-runtime")]
use std::io::Read;
use std::io::Write;
#[cfg(feature = "test-runtime")]
use std::net::TcpListener;
use std::path::Path;
use std::process::{Output, Stdio};
#[cfg(feature = "test-runtime")]
use std::sync::{Arc, Mutex};

use crate::harness::keyring_guard::TestKeys;

const KEY: &str = "made-up-route-key-0123456789";

#[cfg(feature = "test-runtime")]
/// A provider that records every request and answers each with `answer`.
fn provider(answer: String) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(count) = stream.read(&mut chunk) {
                request.extend_from_slice(&chunk[..count]);
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if count == 0 || body.len() >= length {
                    break;
                }
            }
            record
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).into_owned());
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (url, seen)
}

#[cfg(feature = "test-runtime")]
fn response(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn set_api_key_consent(data: &Path, allowed: bool) {
    let answer = if allowed { "on" } else { "off" };
    std::fs::write(
        data.join("context.json"),
        serde_json::json!({"answers": {"allowApiKeyModels": answer}}).to_string(),
    )
    .unwrap();
}

fn wefton(data: &Path, args: &[&str], input: &str) -> Output {
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .arg("api-route")
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_AGENT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).ok();
    let output = child.wait_with_output().unwrap();
    if args.first() == Some(&"set") {
        TestKeys::all_end(data);
    }
    for shown in [&output.stdout, &output.stderr] {
        assert!(
            !String::from_utf8_lossy(shown).contains(KEY),
            "key in output: {args:?}"
        );
    }
    output
}

/// The number of the day the program books on: the one of this computer.
fn today() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let offset = wefton_host_state::local_clock::utc_offset(now as i64).unwrap();
    (now as i64 + offset) as u64 / 86_400
}

fn ok(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn holds_key(folder: &Path) -> bool {
    std::fs::read_dir(folder).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            holds_key(&path)
        } else {
            std::fs::read(&path)
                .is_ok_and(|bytes| bytes.windows(KEY.len()).any(|part| part == KEY.as_bytes()))
        }
    })
}

#[cfg(not(feature = "test-runtime"))]
#[test]
fn api_route_set_list_and_remove_roundtrip() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _keys = TestKeys::of(data);
    let set = [
        "set",
        "--provider",
        "local",
        "--model",
        "m",
        "--base-url",
        "http://127.0.0.1:1/v1/",
        "--actor",
        "human:me",
    ];
    for input in ["", "   \n", "a\nb"] {
        assert!(fails(&wefton(data, &set, input)).contains("api_route_key_invalid"));
    }
    for model in ["  ", &"m".repeat(257)] {
        let mut bad = set;
        bad[4] = model;
        assert_eq!(wefton(data, &bad, KEY).status.code(), Some(2));
    }
    // pi turns run on stored routes: set takes the key now.
    let stored = wefton(data, &set, &format!("{KEY}\n"));
    let shown = String::from_utf8_lossy(&stored.stderr);
    assert!(!shown.contains("not available yet"), "{shown}");
    assert!(!shown.contains("尚未提供"), "{shown}");
    if !stored.status.success() {
        assert!(
            shown.contains("keyring") || shown.contains("金鑰"),
            "a keyring refusal names the keyring: {shown}"
        );
        assert!(
            crate::harness::keyring_skip::skip_without_keyring(),
            "refused although the host keeps keys: {shown}"
        );
        return;
    }
    assert!(
        !holds_key(data),
        "the key lives in the keyring, not in files"
    );
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("route local: 1 entries"), "{listed}");
    assert!(listed.contains("1. local/m well"), "{listed}");
    assert!(!listed.contains(KEY));
    ok(wefton(
        data,
        &["remove", "--provider", "local", "--actor", "human:me"],
        "",
    ));
    assert!(ok(wefton(data, &["list"], "")).contains("no API routes"));
}

#[test]
fn status_names_an_api_key_sign_in_as_billed_and_list_takes_an_actor() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let logins = data.path().join("logins");
        let codex = logins.join("openai.codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
        let auth = codex.join("auth.json");
        std::fs::write(
            &auth,
            format!(r#"{{"auth_mode":"apikey","OPENAI_API_KEY":"{KEY}"}}"#),
        )
        .unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(data.path().join("logins/openai.codex")).unwrap();
        std::fs::write(
            data.path().join("logins/openai.codex/auth.json"),
            format!(r#"{{"auth_mode":"apikey","OPENAI_API_KEY":"{KEY}"}}"#),
        )
        .unwrap();
    }
    for human in [false, true] {
        let shown = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["status", if human { "--human" } else { "--json" }])
            .arg("--data-dir")
            .arg(data.path())
            .env("HOME", home.path())
            .env_remove("WEFTON_AGENT_ID")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&shown.stdout);
        assert!(text.contains("openai.codex"), "{shown:?}");
        assert!(text.contains("turns can be limited") || text.contains("限制回合數"));
        assert!(!text.contains(KEY));
    }
    ok(wefton(data.path(), &["list", "--actor", "human:me"], ""));
}

#[test]
fn status_names_own_key_agents_routes_and_todays_use() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _keys = TestKeys::of(data);
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "api-routes",
            &InsertRecord {
                id: "groq".into(),
                fields: [
                    (
                        "baseUrl".into(),
                        JsonValue::String("https://api.groq.com/openai/v1/".into()),
                    ),
                    (
                        "model".into(),
                        JsonValue::String("openai/gpt-oss-20b".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "api-route-lists",
            &InsertRecord {
                id: "mix".into(),
                fields: [(
                    "entries".into(),
                    JsonValue::Array(vec![JsonValue::Object(
                        [
                            ("provider".to_string(), JsonValue::String("groq".into())),
                            (
                                "model".to_string(),
                                JsonValue::String("openai/gpt-oss-20b".into()),
                            ),
                        ]
                        .into(),
                    )]),
                )]
                .into(),
            },
        )
        .unwrap();
    let day = today();
    store
        .insert(
            "api-usage",
            &InsertRecord {
                id: format!("mix.{day}"),
                fields: [(
                    "used".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(120)),
                )]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "project_7123456789abcdef0123456789abcdef".into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let projects = data
        .join("projects")
        .join("project_7123456789abcdef0123456789abcdef");
    let pstore =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: projects,
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    pstore
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-3".into(),
                fields: [
                    ("name".into(), JsonValue::String("worker-3".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                    ("status".into(), JsonValue::String("ACTIVE".into())),
                    ("runtimePluginId".into(), JsonValue::String("pi.pi".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    let shown = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["status", "--json"])
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&shown.stdout)
        .unwrap_or_else(|_| panic!("status output: {shown:?}"));
    let routes = &value["apiRoutes"];
    let route = |name: &str| {
        routes["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("no {name} route: {routes}"))
            .clone()
    };
    assert_eq!(route("mix")["dayUsed"], 120);
    // A named route has no limit of its own until one is set.
    assert_eq!(route("mix")["dayLimit"], "off");
    // The single key is a route too.
    assert_eq!(route("groq")["entries"].as_array().unwrap().len(), 1);
    assert_eq!(route("groq")["dayUsed"], 0);
    assert_eq!(route("groq")["dayLimit"], 20_000_000);
    assert_eq!(routes["agents"][0]["agent"], "worker-3");
    assert_eq!(routes["agents"][0]["runtime"], "pi.pi");
    assert!(routes["message"].as_str().unwrap().contains("charges"));
    assert!(
        routes["message"]
            .as_str()
            .unwrap()
            .contains("without network access"),
        "status must say the pi agent runs isolated: {}",
        routes["message"]
    );
    let shown = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["status", "--human"])
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(text.contains("worker-3"), "{text}");
    assert!(
        text.contains("route mix: 1 entries, today 120 tokens, day limit off"),
        "{text}"
    );
    assert!(
        text.contains("route groq: 1 entries, today 0 of 20000000 tokens"),
        "{text}"
    );
    assert!(text.contains("charges for every use"), "{text}");
    assert!(text.contains("without network access"), "{text}");
    assert!(!text.contains(KEY));
}

#[test]
fn api_route_list_names_agents_single_use_and_charge() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _keys = TestKeys::of(data);
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "api-routes",
            &InsertRecord {
                id: "nim".into(),
                fields: [
                    (
                        "baseUrl".into(),
                        JsonValue::String("https://integrate.api.nvidia.com/v1/".into()),
                    ),
                    (
                        "model".into(),
                        JsonValue::String("nvidia/nemotron-3-nano-30b-a3b".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let day = today();
    store
        .insert(
            "api-usage",
            &InsertRecord {
                id: format!("nim.{day}"),
                fields: [(
                    "used".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(50)),
                )]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "project_7123456789abcdef0123456789abcdef".into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let pstore =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data
                .join("projects")
                .join("project_7123456789abcdef0123456789abcdef"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    pstore
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-3".into(),
                fields: [
                    ("name".into(), JsonValue::String("worker-3".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                    ("status".into(), JsonValue::String("ACTIVE".into())),
                    ("runtimePluginId".into(), JsonValue::String("pi.pi".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    let shown = ok(wefton(data, &["list"], ""));
    assert!(shown.contains("worker-3"), "{shown}");
    assert!(
        shown.contains("route nim: 1 entries, today 50 of 20000000 tokens"),
        "{shown}"
    );
    assert!(shown.contains("charges for every use"), "{shown}");
    let shown = ok(wefton(data, &["list", "--json"], ""));
    let value: serde_json::Value = serde_json::from_str(&shown).unwrap();
    let nim = value["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["name"] == "nim")
        .unwrap();
    assert_eq!(nim["dayUsed"], 50);
    assert_eq!(nim["dayLimit"], 20_000_000);
    assert_eq!(nim["keyStored"], false);
    assert_eq!(value["agents"][0]["agent"], "worker-3");
    assert_eq!(value["agents"][0]["runtime"], "pi.pi");
    assert!(value["message"].as_str().unwrap().contains("charges"));
}

fn wefton_env(data: &Path, args: &[&str], input: &str, envs: &[(&str, &str)]) -> Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .arg("api-route")
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_AGENT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).ok();
    child.wait_with_output().unwrap()
}

fn fails(output: &Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn api_route_route_commands_order_entries_and_list_shows_them() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    // Table-known providers need no stored key to be ordered.
    let out = ok(wefton(
        data,
        &[
            &["route-add", "--route", "mix", "--provider", "groq"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    assert!(out.contains("position=1"), "{out}");
    ok(wefton(
        data,
        &[
            &[
                "route-add",
                "--route",
                "mix",
                "--provider",
                "nim",
                "--position",
                "1",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("route mix: 2 entries"), "{listed}");
    assert!(listed.contains("1. nim/"), "{listed}");
    assert!(listed.contains("2. groq/"), "{listed}");
    assert!(listed.contains("off: no key stored"), "{listed}");
    assert!(listed.contains("today 0 tokens, day limit off"), "{listed}");
    assert!(
        listed.contains("the provider charges for every use"),
        "{listed}"
    );
    let json = ok(wefton(data, &["list", "--json"], ""));
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    let routes = parsed["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0]["name"], "mix");
    assert_eq!(routes[0]["entries"][0]["provider"], "nim");
    assert_eq!(routes[0]["entries"][0]["health"], "off");
    assert_eq!(routes[0]["dayLimit"], "off");
    // Move groq first, then remove nim; the last removal keeps the empty route.
    ok(wefton(
        data,
        &[
            &[
                "route-order",
                "--route",
                "mix",
                "--provider",
                "groq",
                "--position",
                "1",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("1. groq/"), "{listed}");
    ok(wefton(
        data,
        &[
            &["route-remove", "--route", "mix", "--provider", "nim"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("route mix: 1 entries"), "{listed}");
    ok(wefton(
        data,
        &[
            &["route-remove", "--route", "mix", "--provider", "groq"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("route mix: 0 entries"), "{listed}");
    // A route cannot name an address of its own: entries are provider ids.
    let denied = fails(&wefton(
        data,
        &[
            &[
                "route-add",
                "--route",
                "mix",
                "--provider",
                "https://127.0.0.1:9/v1/",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    assert!(denied.contains("use: wefton api-route"), "{denied}");
}

#[test]
fn api_route_even_a_live_leader_cannot_change_spending() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    // A project with a leader, a worker, and a lease held by the leader.
    let projects = data.join("projects").join("p1");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: projects,
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    for (id, role) in [("lead-1", "leader"), ("work-1", "worker")] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("role".into(), JsonValue::String(role.into())),
                        ("status".into(), JsonValue::String("ACTIVE".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".into(),
                fields: [
                    ("leaderId".into(), JsonValue::String("lead-1".into())),
                    (
                        "expiresAt".into(),
                        JsonValue::String("2999-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    for provider in ["groq", "nim"] {
        let out = ok(wefton(
            data,
            &[
                "route-add",
                "--route",
                "mix",
                "--provider",
                provider,
                "--actor",
                "human:owner",
            ],
            "",
        ));
        assert!(out.contains("route=mix"), "{out}");
    }
    // A live lease does not confer authority over money.
    for args in [
        vec!["route-add", "--route", "mix", "--provider", "gemini"],
        vec!["route-remove", "--route", "mix", "--provider", "groq"],
        vec!["route-limits", "--route", "mix", "--day-tokens", "off"],
        vec![
            "route-order",
            "--route",
            "mix",
            "--provider",
            "nim",
            "--position",
            "1",
        ],
        vec!["check", "--provider", "groq"],
        vec!["remove", "--provider", "groq"],
    ] {
        for actor in ["agent:lead-1", "agent:work-1"] {
            let cmd = [&args[..], &["--project", "p1", "--actor", actor]].concat();
            let denied = fails(&wefton(data, &cmd, ""));
            assert!(denied.contains("api_route_person_only"), "{cmd:?} {denied}");
        }
    }
    // Setting a key also requires a person.
    let denied = fails(&wefton(
        data,
        &[
            "set",
            "--provider",
            "groq",
            "--project",
            "p1",
            "--actor",
            "agent:lead-1",
        ],
        KEY,
    ));
    assert!(
        denied.contains("api_route_person_only") || denied.contains("use: wefton"),
        "{denied}"
    );
    // A sandboxed leader is still never allowed.
    let denied = fails(&wefton_env(
        data,
        &[
            "route-remove",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--project",
            "p1",
            "--actor",
            "agent:lead-1",
        ],
        "",
        &[("WEFTON_SANDBOX", "1")],
    ));
    assert!(denied.contains("sandbox_person_refused"), "{denied}");
    let denied = fails(&wefton_env(
        data,
        &[
            "route-order",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--position",
            "1",
            "--project",
            "p1",
            "--actor",
            "agent:lead-1",
        ],
        "",
        &[("WEFTON_SANDBOX", "1")],
    ));
    assert!(denied.contains("sandbox_person_refused"), "{denied}");
}

#[test]
fn api_route_route_order_refuses_a_dead_or_missing_lease() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    // Three projects whose leader holds no live lease: none, run out,
    // and released while still in date.
    for (project, lease) in [
        ("p-none", None),
        (
            "p-expired",
            Some(vec![
                ("leaderId".to_string(), JsonValue::String("lead-1".into())),
                (
                    "expiresAt".to_string(),
                    JsonValue::String("2000-01-01T00:00:00.000Z".into()),
                ),
            ]),
        ),
        (
            "p-released",
            Some(vec![
                ("leaderId".to_string(), JsonValue::String("lead-1".into())),
                (
                    "expiresAt".to_string(),
                    JsonValue::String("2999-01-01T00:00:00.000Z".into()),
                ),
                ("released".to_string(), JsonValue::Bool(true)),
            ]),
        ),
    ] {
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.join("projects").join(project),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            });
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: "lead-1".into(),
                    fields: [
                        ("role".into(), JsonValue::String("leader".into())),
                        ("status".into(), JsonValue::String("ACTIVE".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        if let Some(fields) = lease {
            store
                .insert(
                    "leases",
                    &InsertRecord {
                        id: project.into(),
                        fields: fields.into_iter().collect(),
                    },
                )
                .unwrap();
        }
    }
    for provider in ["groq", "nim"] {
        ok(wefton(
            data,
            &[
                "route-add",
                "--route",
                "mix",
                "--provider",
                provider,
                "--actor",
                "human:owner",
            ],
            "",
        ));
    }
    for project in ["p-none", "p-expired", "p-released"] {
        let denied = fails(&wefton(
            data,
            &[
                "route-order",
                "--route",
                "mix",
                "--provider",
                "nim",
                "--position",
                "1",
                "--project",
                project,
                "--actor",
                "agent:lead-1",
            ],
            "",
        ));
        assert!(denied.contains("person_only"), "{project}: {denied}");
    }
}

#[test]
fn api_route_removing_the_last_entry_keeps_limits_and_use() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    ok(wefton(
        data,
        &[
            "route-add",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--actor",
            "human:owner",
        ],
        "",
    ));
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let row = store.get("api-route-lists", "mix").unwrap().unwrap();
    let mut fields = row.fields.clone();
    fields.insert(
        "dayTokens".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(123_456)),
    );
    fields.insert(
        "turnTokens".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(7_890)),
    );
    let mut patch = row.clone();
    patch.fields = fields;
    store.delete("api-route-lists", "mix", None).unwrap();
    store
        .insert(
            "api-route-lists",
            &InsertRecord {
                id: "mix".into(),
                fields: patch.fields,
            },
        )
        .unwrap();
    let day = today();
    store
        .insert(
            "api-usage",
            &InsertRecord {
                id: format!("mix.{day}"),
                fields: [(
                    "used".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(555)),
                )]
                .into(),
            },
        )
        .unwrap();
    // Taking away the last entry keeps the route, its limits, and use.
    ok(wefton(
        data,
        &[
            "route-remove",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--actor",
            "human:owner",
        ],
        "",
    ));
    let row = store.get("api-route-lists", "mix").unwrap().unwrap();
    assert_eq!(
        row.fields.get("entries"),
        Some(&JsonValue::Array(Vec::new())),
        "no entries left"
    );
    assert_eq!(
        row.fields.get("dayTokens"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(123_456))),
        "the day limit stays"
    );
    assert_eq!(
        row.fields.get("turnTokens"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(7_890))),
        "the turn limit stays"
    );
    let used = store
        .get("api-usage", &format!("mix.{day}"))
        .unwrap()
        .unwrap();
    assert_eq!(
        used.fields.get("used"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(555))),
        "what was used stays"
    );
}

#[test]
fn api_route_remove_is_never_for_a_bound_or_sandboxed_agent() {
    let data = tempfile::tempdir().unwrap();
    // Every marker refuses before the command runs: a bound process is its
    // agent, and nobody in a sandbox or in worker mode is a person.
    for (name, value, reason) in [
        (
            "WEFTON_PRINCIPAL",
            "agent:worker-1",
            "identity_actor_forbidden",
        ),
        ("WEFTON_AGENT_ID", "w1", "identity_actor_forbidden"),
        ("WEFTON_SANDBOX", "1", "sandbox_person_refused"),
        ("WEFTON_WORKER", "1", "sandbox_person_refused"),
    ] {
        let refused = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["api-route", "remove", "--provider", "local"])
            .args(["--actor", "human:me", "--data-dir"])
            .arg(data.path())
            .env(name, value)
            .output()
            .unwrap();
        assert!(!refused.status.success(), "{name}: removal ran");
        let shown = String::from_utf8_lossy(&refused.stderr);
        assert!(shown.contains(reason), "{name}: {shown}");
    }
}

#[cfg(feature = "test-runtime")]
/// A worker may look: the list and the limits of a route, and nothing else.
#[test]
fn api_route_a_bound_worker_can_look_at_routes_and_limits() {
    let data = tempfile::tempdir().unwrap();
    set_api_key_consent(data.path(), true);
    let human = ["--actor", "human:owner"];
    let add = ["route-add", "--route", "mix", "--provider", "groq"];
    ok(wefton(data.path(), &[&add[..], &human[..]].concat(), ""));
    let bound = |args: &[&str]| {
        wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .arg("api-route")
            .args(args)
            .arg("--data-dir")
            .arg(data.path())
            .env("WEFTON_PRINCIPAL", "agent:worker-1")
            .output()
            .unwrap()
    };
    for look in [&["list"][..], &["route-limits", "--route", "mix"]] {
        let seen = ok(bound(look));
        assert!(seen.contains("route mix: 1 entries"), "{look:?}: {seen}");
    }
    let set = bound(&["route-limits", "--route", "mix", "--day-tokens", "1"]);
    assert!(!set.status.success(), "a worker set a limit");
}

#[test]
fn api_route_recovery_after_restart_keeps_the_configured_address_and_model() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let url = "http://127.0.0.1:1/custom/";
    for provider in ["groq", "spare"] {
        store
            .insert(
                "api-routes",
                &InsertRecord {
                    id: provider.into(),
                    fields: [
                        ("baseUrl".into(), JsonValue::String(url.into())),
                        ("model".into(), JsonValue::String("our;model".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let refused = wefton(
            data,
            &["check", "--provider", provider, "--actor", "human:me"],
            "",
        );
        let shown = fails(&refused);
        if shown.contains("storageUnavailable")
            && crate::harness::keyring_skip::skip_without_keyring()
        {
            return;
        }
        assert!(
            shown.contains(&format!("api-route set --provider {provider}")),
            "{shown}"
        );
        assert!(
            shown.contains("--base-url") && shown.contains(url),
            "{shown}"
        );
        assert!(shown.contains("--model 'our;model'"), "{shown}");
    }
}

#[test]
fn api_route_check_refuses_a_stored_plain_address_before_the_key() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let fields = [
        (
            "baseUrl".into(),
            JsonValue::String("http://127.0.0.2:1/v1/".into()),
        ),
        ("model".into(), JsonValue::String("m".into())),
    ];
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: data.to_path_buf(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
    .insert(
        "api-routes",
        &InsertRecord {
            id: "local".into(),
            fields: fields.into(),
        },
    )
    .unwrap();
    let refused = wefton(
        data,
        &["check", "--provider", "local", "--actor", "human:me"],
        "",
    );
    let shown = String::from_utf8_lossy(&refused.stderr);
    assert!(shown.contains("api_route_base_url_unsupported"), "{shown}");
}

#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_api_route_rotation_publishes_address_and_key_together() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let good =
        r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
    let (old, before) = provider(response("200 OK", "", good));
    let (new, after) = provider(response("200 OK", "", good));
    let replace = |url: &str, input: &str| {
        wefton(
            data,
            &[
                "set",
                "--provider",
                "groq",
                "--actor",
                "human:me",
                "--base-url",
                url,
            ],
            input,
        )
    };
    let check = ["check", "--provider", "groq", "--actor", "human:me"];
    ok(replace(&old, KEY));
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER stop_route BEFORE UPDATE ON records
        WHEN OLD.collection='api-routes' BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
    )
    .unwrap();
    let second = "made-up-replacement-0123456789";
    assert!(!replace(&new, second).status.success());
    ok(wefton(data, &check, ""));
    assert!(before.lock().unwrap()[0].contains(KEY));
    assert!(after.lock().unwrap().is_empty());

    db.execute_batch("DROP TRIGGER stop_route").unwrap();
    ok(replace(&new, second));
    assert!(ok(wefton(data, &["list"], "")).contains("key stored"));
    ok(wefton(data, &check, ""));
    assert_eq!(before.lock().unwrap().len(), 1);
    assert!(after.lock().unwrap()[0].contains(second));
    ok(wefton(
        data,
        &["remove", "--provider", "groq", "--actor", "human:me"],
        "",
    ));
    let again = wefton(
        data,
        &["remove", "--provider", "groq", "--actor", "human:me"],
        "",
    );
    assert!(fails(&again).contains("api_route_not_configured"));
}

#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_api_route_check_respects_limits_and_books_every_probe() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _keys = TestKeys::of(data);
    let good = r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"cost":0.125}}"#;
    let (url, seen) = provider(response("200 OK", "", good));
    ok(wefton(
        data,
        &[
            "set",
            "--provider",
            "groq",
            "--base-url",
            &url,
            "--actor",
            "human:me",
        ],
        KEY,
    ));
    let limits = |day: &str, turn: &str| {
        let shown = ok(wefton(
            data,
            &[
                "route-limits",
                "--route",
                "groq",
                "--day-tokens",
                day,
                "--turn-tokens",
                turn,
                "--actor",
                "human:me",
                "--json",
            ],
            "",
        ));
        serde_json::from_str::<serde_json::Value>(&shown).unwrap()
    };
    let check = ["check", "--provider", "groq", "--actor", "human:me"];
    assert!(fails(&wefton(data, &check, "")).contains("api_key_models_disabled"));
    assert!(seen.lock().unwrap().is_empty());
    set_api_key_consent(data, true);
    limits("1", "off");
    // A refusal by our own books must not send even a diagnostic request.
    let refused = fails(&wefton(data, &check, ""));
    assert!(refused.contains("api_route_check_limit"), "{refused}");
    assert!(seen.lock().unwrap().is_empty());
    limits("50000", "100");
    assert!(fails(&wefton(data, &check, "")).contains("api_route_check_limit"));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(limits("50000", "50000")["dayUsed"], 15);
    let said = ok(wefton(data, &check, ""));
    assert!(
        said.contains("17 KB") && said.contains("charges for them"),
        "{said}"
    );
    assert_eq!(seen.lock().unwrap().len(), 4);
    let account = limits("50000", "50000");
    assert_eq!(account["dayUsed"], 60);
    assert_eq!(account["costReported"], 0.5);

    // The first failure keeps its input estimate. The remaining allowance
    // cannot fund the direct request for the provider's own words.
    let (url, failed) = provider(response(
        "500 Internal Server Error",
        "",
        r#"{"error":{"message":"busy"}}"#,
    ));
    ok(wefton(
        data,
        &[
            "set",
            "--provider",
            "groq",
            "--base-url",
            &url,
            "--actor",
            "human:me",
        ],
        KEY,
    ));
    limits("105", "50000");
    assert!(!wefton(data, &check, "").status.success());
    assert_eq!(failed.lock().unwrap().len(), 1);
    let account = limits("50000", "50000");
    assert!(account["dayEstimated"].as_u64().unwrap() > 0);
    ok(wefton(
        data,
        &["remove", "--provider", "groq", "--actor", "human:me"],
        "",
    ));
}

#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_api_route_claude_cache_report_needs_no_paid_repeats() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let good = r#"{"id":"msg","model":"claude-haiku-4-5","type":"message","role":"assistant","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":8,"output_tokens":5,"cache_read_input_tokens":2}}"#;
    let (url, seen) = provider(response("200 OK", "", good));
    ok(wefton(
        data,
        &[
            "set",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--actor",
            "human:me",
        ],
        KEY,
    ));
    let asked = ok(wefton(
        data,
        &[
            "check",
            "--provider",
            "anthropic",
            "--actor",
            "human:me",
            "--json",
        ],
        "",
    ));
    let asked: serde_json::Value = serde_json::from_str(&asked).unwrap();
    assert_eq!(asked["reportsCachedInput"], true, "{asked}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].contains("POST /v1/messages") && seen[0].contains(KEY));
    let shown = ok(wefton(
        data,
        &["route-limits", "--route", "anthropic", "--json"],
        "",
    ));
    let account: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(account["dayUsed"], 13);
    assert_eq!(account["dayCached"], 2);
    ok(wefton(
        data,
        &["remove", "--provider", "anthropic", "--actor", "human:me"],
        "",
    ));
}

#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_api_route_set_check_and_remove_keep_the_key_out_of_sight() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let good = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
    let (url, seen) = provider(response("200 OK", "", good));
    let set = |url: &str| {
        ok(wefton(
            data,
            &[
                "set",
                "--provider",
                "local",
                "--model",
                "m",
                "--base-url",
                url,
                "--actor",
                "human:me",
            ],
            &format!("{KEY}\n"),
        ))
    };
    set(&url);
    assert!(ok(wefton(data, &["list"], "")).contains("1. local/m"));
    let check = ["check", "--provider", "local", "--actor", "human:me"];
    let said = ok(wefton(data, &check, ""));
    assert!(
        said.contains("charges for them") && said.contains(&url),
        "{said}"
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].contains(KEY), "the provider gets the key");
    }
    // With --json the number of requests is the provider's own count.
    let asked = ok(wefton(data, &[&check[..], &["--json"]].concat(), ""));
    let asked: serde_json::Value = serde_json::from_str(&asked).unwrap();
    assert_eq!(asked["requests"], 1);
    assert!(asked["proxy"].is_null(), "{asked}");
    assert_eq!(seen.lock().unwrap().len(), 2);
    // A usage that does not say what was cached is asked about twice more.
    let silent = good.replace(
        "}]}",
        r#"}],"usage":{"prompt_tokens":9000,"completion_tokens":1}}"#,
    );
    let (url, counted) = provider(response("200 OK", "", &silent));
    set(&url);
    let asked = ok(wefton(data, &[&check[..], &["--json"]].concat(), ""));
    let asked: serde_json::Value = serde_json::from_str(&asked).unwrap();
    assert_eq!(asked["requests"], 3, "{asked}");
    assert_eq!(asked["reportsCachedInput"], false, "{asked}");
    assert_eq!(counted.lock().unwrap().len(), 3);

    // A successful HTTP status and an empty choice are not a chat answer.
    let (url, _) = provider(response("200 OK", "", r#"{"choices":[{}]}"#));
    set(&url);
    assert!(
        !wefton(data, &[&check[..], &["--json"]].concat(), "")
            .status
            .success()
    );

    // A wrong key: the provider's words come back without the key.
    let echo = format!(r#"{{"error":{{"message":"bad key {KEY}"}}}}"#);
    let (url, _) = provider(response("401 Unauthorized", "", &echo));
    set(&url);
    let refused = wefton(data, &check, "");
    assert!(!refused.status.success());

    let encoded = wefton_gateway::routes::key_forms(KEY)[2].clone();
    let echo = format!(r#"{{"error":{{"message":"bad key {encoded}"}}}}"#);
    let (url, _) = provider(response("401 Unauthorized", "", &echo));
    set(&url);
    let refused = wefton(data, &check, "");
    assert!(!refused.status.success());
    assert!(!String::from_utf8_lossy(&refused.stdout).contains(&encoded));
    assert!(!String::from_utf8_lossy(&refused.stderr).contains(&encoded));

    // A redirect to another address never takes the key along.
    let (other, other_seen) = provider(response("200 OK", "", good));
    let (url, _) = provider(response(
        "307 Temporary Redirect",
        &format!("location: {other}chat/completions\r\n"),
        "{}",
    ));
    set(&url);
    wefton(data, &check, "");
    assert!(
        other_seen
            .lock()
            .unwrap()
            .iter()
            .all(|request| !request.contains(KEY))
    );

    // Nor is a redirect on the same address followed: the probe and the
    // one direct request for the provider's own words each ask once.
    let (url, again) = provider(response(
        "307 Temporary Redirect",
        "location: /v1/chat/completions\r\n",
        "{}",
    ));
    set(&url);
    assert!(!wefton(data, &check, "").status.success());
    assert_eq!(again.lock().unwrap().len(), 2);

    // Refusals.
    let agent = wefton(
        data,
        &["remove", "--provider", "local", "--actor", "agent:a"],
        "",
    );
    assert!(!agent.status.success());
    let remote = wefton(
        data,
        &[
            "set",
            "--provider",
            "far",
            "--model",
            "m",
            "--base-url",
            "http://example.com/v1/",
            "--actor",
            "human:me",
        ],
        KEY,
    );
    assert!(String::from_utf8_lossy(&remote.stderr).contains("https"));
    let argument = wefton(data, &["set", "--provider", "local", KEY], "");
    assert!(!argument.status.success());

    assert!(!holds_key(data), "the key is in a file of the data folder");
    ok(wefton(
        data,
        &["remove", "--provider", "local", "--actor", "human:me"],
        "",
    ));
    let audit = std::fs::read_to_string(data.join(wefton_foundation::AUDIT_LOG_FILE)).unwrap();
    assert!(audit.contains("api-route.set") && audit.contains("api-route.remove"));
    let gone = wefton(data, &check, "");
    assert!(String::from_utf8_lossy(&gone.stderr).contains("api-route set"));
}

#[test]
fn api_route_write_commands_answer_in_json_when_asked() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    let added = ok(wefton(
        data,
        &[
            &[
                "route-add",
                "--route",
                "mix",
                "--provider",
                "groq",
                "--json",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let parsed: serde_json::Value = serde_json::from_str(&added).unwrap();
    assert_eq!(parsed["route"], "mix");
    assert_eq!(parsed["provider"], "groq");
    assert_eq!(parsed["position"], 1);
    let moved = ok(wefton(
        data,
        &[
            &[
                "route-order",
                "--route",
                "mix",
                "--provider",
                "groq",
                "--position",
                "1",
                "--json",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let parsed: serde_json::Value = serde_json::from_str(&moved).unwrap();
    assert_eq!(parsed["route"], "mix");
    assert_eq!(parsed["position"], 1);
    let removed = ok(wefton(
        data,
        &[
            &[
                "route-remove",
                "--route",
                "mix",
                "--provider",
                "groq",
                "--json",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let parsed: serde_json::Value = serde_json::from_str(&removed).unwrap();
    assert_eq!(parsed["route"], "mix");
    assert_eq!(parsed["provider"], "groq");
}

#[test]
fn api_route_add_refuses_a_duplicate_entry() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    ok(wefton(
        data,
        &[
            &["route-add", "--route", "mix", "--provider", "groq"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let again = wefton(
        data,
        &[
            &["route-add", "--route", "mix", "--provider", "groq"],
            &human[..],
        ]
        .concat(),
        "",
    );
    let stderr = fails(&again);
    assert!(stderr.contains("api_route_entry_duplicate"), "{stderr}");
    // The same provider with another model is a neighbour, not a copy.
    ok(wefton(
        data,
        &[
            &[
                "route-add",
                "--route",
                "mix",
                "--provider",
                "groq",
                "--model",
                "other-model",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("route mix: 2 entries"), "{listed}");
}

/// Every file under `dir` with its bytes, so a read command can prove
/// it wrote nothing.
fn dir_snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
        entries.sort_by_key(|entry| entry.as_ref().unwrap().path());
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    std::fs::read(&path).unwrap(),
                ));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn api_route_list_and_status_speak_chinese_too() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "api-routes",
            &InsertRecord {
                id: "groq".into(),
                fields: [
                    (
                        "baseUrl".into(),
                        JsonValue::String("https://api.groq.com/openai/v1/".into()),
                    ),
                    (
                        "model".into(),
                        JsonValue::String("openai/gpt-oss-20b".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    ok(wefton(
        data,
        &[
            "route-add",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--actor",
            "human:owner",
        ],
        "",
    ));
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "project_7123456789abcdef0123456789abcdef".into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: data
            .join("projects")
            .join("project_7123456789abcdef0123456789abcdef"),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
    .insert(
        "agents",
        &InsertRecord {
            id: "worker-3".into(),
            fields: [
                ("name".into(), JsonValue::String("worker-3".into())),
                ("role".into(), JsonValue::String("worker".into())),
                ("status".into(), JsonValue::String("ACTIVE".into())),
                ("runtimePluginId".into(), JsonValue::String("pi.pi".into())),
            ]
            .into(),
        },
    )
    .unwrap();
    let listed = ok(wefton(data, &["list"], ""));
    for needle in [
        "路由 mix",
        "個項目",
        "已關閉",
        "尚未儲存金鑰",
        "openai/gpt-oss-20b",
        "今日 0 / 20000000 token",
    ] {
        assert!(listed.contains(needle), "{needle} missing: {listed}");
    }
    let shown = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["status", "--human"])
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&shown.stdout).into_owned();
    for needle in [
        "路由 mix：1 個項目",
        "使用自己金鑰的代理",
        "每日上限已關閉",
        "今日 0 / 20000000 token",
    ] {
        assert!(text.contains(needle), "{needle} missing: {text}");
    }
}

#[test]
fn api_route_list_and_status_name_the_80_percent_notice_with_its_commands() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    ok(wefton(
        data,
        &[
            &["route-add", "--route", "mix", "--provider", "groq"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    ok(wefton(
        data,
        &[
            &["route-limits", "--route", "mix", "--day-tokens", "2000000"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let day = today();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    // Under 80 percent nothing is said.
    store
        .insert(
            "api-usage",
            &InsertRecord {
                id: format!("mix.{day}"),
                fields: [("used".into(), JsonValue::Number(JsonNumber::Unsigned(100)))].into(),
            },
        )
        .unwrap();
    let listed = ok(wefton(data, &["list"], ""));
    assert!(!listed.contains("of the limit set in wefton"), "{listed}");
    // From 80 percent on: the route, the use, whose limit it is, the command.
    store
        .update("api-usage", &format!("mix.{day}"), None, &mut |row| {
            row.fields.insert(
                "used".into(),
                JsonValue::Number(JsonNumber::Unsigned(1_600_000)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let listed = ok(wefton(data, &["list"], ""));
    for needle in [
        "route mix has used 80% of the limit set in wefton",
        "1600000 of 2000000 tokens",
        "route-limits --route mix --day-tokens 4000000",
        "wefton 所設上限的 80%",
    ] {
        assert!(listed.contains(needle), "{needle} missing: {listed}");
    }
    let json = ok(wefton(data, &["list", "--json"], ""));
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    let route = parsed["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["name"] == "mix")
        .unwrap();
    assert!(
        route["notice"]["raise"]
            .as_str()
            .unwrap()
            .contains("route-limits --route mix")
    );
    let shown = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["status", "--human"])
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(text.contains("route mix has used 80%"), "{text}");
    // A switched-off limit never warns.
    ok(wefton(
        data,
        &[
            &["route-limits", "--route", "mix", "--day-tokens", "off"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let listed = ok(wefton(data, &["list"], ""));
    assert!(!listed.contains("of the limit set in wefton"), "{listed}");
    assert!(
        listed.contains("today 1600000 tokens, day limit off"),
        "{listed}"
    );
}

#[test]
fn api_route_list_writes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    ok(wefton(
        data,
        &[
            "route-add",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--actor",
            "human:owner",
        ],
        "",
    ));
    let before = dir_snapshot(data);
    assert!(!before.is_empty());
    ok(wefton(data, &["list"], ""));
    ok(wefton(data, &["list", "--json"], ""));
    assert_eq!(dir_snapshot(data), before);
}

#[test]
fn api_route_route_limits_show_set_and_off() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    ok(wefton(
        data,
        &[
            &["route-add", "--route", "mix", "--provider", "groq"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let shown = ok(wefton(
        data,
        &[&["route-limits", "--route", "mix"], &human[..]].concat(),
        "",
    ));
    assert!(shown.contains("per turn 3000000"), "{shown}");
    assert!(shown.contains("day limit off"), "{shown}");
    let set = ok(wefton(
        data,
        &[
            &[
                "route-limits",
                "--route",
                "mix",
                "--day-tokens",
                "5000000",
                "--json",
            ],
            &human[..],
        ]
        .concat(),
        "",
    ));
    let parsed: serde_json::Value = serde_json::from_str(&set).unwrap();
    assert_eq!(parsed["dayLimit"], 5000000);
    assert_eq!(parsed["turnLimit"], 3_000_000);
    let listed = ok(wefton(data, &["list"], ""));
    assert!(listed.contains("today 0 of 5000000 tokens"), "{listed}");
    let off = ok(wefton(
        data,
        &[
            &["route-limits", "--route", "mix", "--turn-tokens", "off"],
            &human[..],
        ]
        .concat(),
        "",
    ));
    assert!(off.contains("per turn off"), "{off}");
    let agent = wefton(
        data,
        &[
            "route-limits",
            "--route",
            "mix",
            "--day-tokens",
            "1",
            "--actor",
            "agent:sneaky",
        ],
        "",
    );
    assert!(fails(&agent).contains("person_only"));
    let missing = wefton(
        data,
        &[&["route-limits", "--route", "nope"], &human[..]].concat(),
        "",
    );
    assert!(fails(&missing).contains("api-route route-add --route nope"));
}

/// The route of all keys has no list; its limits are set and shown like those
/// of any other, under both of its names, and it stays whole.
#[test]
fn api_route_limits_of_the_route_of_all_keys_can_be_set() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _keys = TestKeys::of(data);
    let run = |args: &[&str]| {
        let args = [args, &["--actor", "human:owner", "--json"]].concat();
        wefton(data, &args, "")
    };
    let nothing = run(&["route-limits", "--route", "all-keys", "--day-tokens", "9"]);
    assert!(!nothing.status.success(), "no key, no such route");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    for id in ["nim", "groq"] {
        let fields = [("baseUrl", "https://a.example.com/v1/"), ("model", "m")]
            .map(|(name, value)| (name.to_string(), JsonValue::String(value.into())));
        let row = InsertRecord {
            id: id.into(),
            fields: fields.into(),
        };
        store.insert("api-routes", &row).unwrap();
    }
    for (name, flag, field) in [
        ("all-keys", "--day-tokens", "dayLimit"),
        ("default", "--turn-tokens", "turnLimit"),
    ] {
        let set = ok(run(&["route-limits", "--route", name, flag, "1000"]));
        let shown: serde_json::Value = serde_json::from_str(&set).unwrap();
        assert_eq!(shown[field], 1_000, "{name}: {set}");
        assert_eq!(shown["entries"].as_array().unwrap().len(), 2);
    }
    let listed = ok(wefton(data, &["list"], ""));
    assert!(
        listed.contains("route all-keys: 2 entries, today 0 of 1000 tokens, per turn 1000"),
        "{listed}"
    );
}

/// Zero, a number no reader keeps exactly, and words are no limits; and off is
/// its own value in the store, not a number.
#[test]
fn api_route_limits_take_a_sane_number_or_off() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    let add = ["route-add", "--route", "mix", "--provider", "groq"];
    ok(wefton(data, &[&add[..], &human[..]].concat(), ""));
    let limits = |value: &str| {
        let set = ["route-limits", "--route", "mix", "--day-tokens", value];
        wefton(data, &[&set[..], &human[..]].concat(), "")
    };
    for bad in [
        "0",
        "-1",
        "18446744073709551615",
        "9007199254740992",
        "none",
    ] {
        assert!(!limits(bad).status.success(), "{bad} was taken");
    }
    ok(limits("9007199254740991"));
    ok(limits("off"));
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let row = store.get("api-route-lists", "mix").unwrap().unwrap();
    assert_eq!(
        row.fields.get("dayTokens"),
        Some(&JsonValue::String("off".into()))
    );
}

/// One name has one day account: a route cannot take the name of a provider.
#[test]
fn api_route_names_are_unique_over_routes_and_providers() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    for alias in ["all-keys", "default"] {
        let taken = wefton(
            data,
            &[
                "set",
                "--provider",
                alias,
                "--model",
                "m",
                "--base-url",
                "http://127.0.0.1:1/v1/",
                "--actor",
                "human:owner",
            ],
            KEY,
        );
        assert!(fails(&taken).contains("api_route_name_taken"), "{alias}");
    }
    for name in ["groq", "all-keys", "default"] {
        let taken = wefton(
            data,
            &[
                "route-add",
                "--route",
                name,
                "--provider",
                "nim",
                "--actor",
                "human:owner",
            ],
            "",
        );
        assert!(fails(&taken).contains("api_route_name_taken"), "{name}");
    }
}

#[test]
fn api_route_remove_and_order_name_route_add_for_a_missing_route() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    set_api_key_consent(data, true);
    let _keys = TestKeys::of(data);
    let human = ["--actor", "human:owner"];
    for args in [
        vec!["route-remove", "--route", "mix", "--provider", "groq"],
        vec![
            "route-order",
            "--route",
            "mix",
            "--provider",
            "groq",
            "--position",
            "1",
        ],
    ] {
        let out = wefton(data, &[&args[..], &human[..]].concat(), "");
        let stderr = fails(&out);
        assert!(
            stderr.contains("api-route route-add --route mix"),
            "{stderr}"
        );
        assert!(!stderr.contains("api-route set --provider mix"), "{stderr}");
    }
}

#[test]
fn pi_routes_appear_in_spawn_policy() {
    use wefton_feature_ports::models::ModelService;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let h = crate::harness::Prod::new();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: h.data_dir().to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    for id in ["acme", "globex"] {
        store
            .insert(
                "api-routes",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        (
                            "baseUrl".to_string(),
                            JsonValue::String("http://127.0.0.1:1/v1/".into()),
                        ),
                        ("model".to_string(), JsonValue::String("m".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    // A route is a model name for pi: spawn and dispatch validate
    // `--model <route>` against these rows.
    let policy = h.handles().spawn_model_policy().unwrap();
    let pi: Vec<_> = policy
        .catalog
        .iter()
        .filter(|row| row.runtime == "pi")
        .collect();
    assert_eq!(pi.len(), 3, "both routes, and the one of all keys");
    assert!(pi.iter().any(|row| row.model == "acme"));
    assert!(pi.iter().any(|row| row.model == "globex"));
    assert!(pi.iter().all(|row| row.efforts.is_empty()));
}

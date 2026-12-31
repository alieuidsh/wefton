#![cfg(target_os = "linux")]
//! `web fetch` and `browser open` through the installed binary: the one
//! address check on literal forms, and the project and actor policy
//! (flags honoured, principals parsed, unknowns refused, environment
//! identity never trusted). No request leaves this host.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_foundation::core_error::JsonValue;

fn wefton_bin() -> PathBuf {
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_wefton") {
        return path.into();
    }
    let executable = std::env::current_exe().expect("locate the test executable");
    executable
        .parent()
        .and_then(Path::parent)
        .expect("locate the cargo profile directory")
        .join("wefton")
}

/// A test directory removed when the test ends, on every path.
struct Scratch(tempfile::TempDir);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.0.path()
    }
}

fn scratch(name: &str) -> Scratch {
    Scratch(
        tempfile::Builder::new()
            .prefix(&format!("wefton-webcli-{name}-"))
            .tempdir()
            .unwrap(),
    )
}

struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn run(data: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    run_in(data, args, env, None)
}

fn run_in(data: &Path, args: &[&str], env: &[(&str, &str)], cwd: Option<&Path>) -> Run {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let local_url = format!("http://{}/", listener.local_addr().unwrap());
    let mut command = wefton_testkit::command_from(wefton_bin());
    command
        .args(args.iter().map(|arg| {
            if *arg == CLOSED {
                local_url.as_str()
            } else {
                arg
            }
        }))
        .arg("--data-dir")
        .arg(data);
    // No terminal: nothing the child starts may ask, and nothing may
    // be downloaded without the person's yes.
    command.stdin(std::process::Stdio::null());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    wefton_testkit::test_lang::pin_child_lang(&mut command);
    for key in [
        "WEFTON_PROJECT",
        "WEFTON_PROJECT_ID",
        "WEFTON_ACTOR",
        "WEFTON_AGENT_ID",
        "WEFTON_AGENT",
        "WEFTON_PRINCIPAL",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env_remove(key);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    assert!(listener.accept().is_err(), "unexpected loopback connection");
    Run {
        ok: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn state(data: &Path) -> Arc<dyn wefton_state_ports::store::StatePorts> {
    use wefton_state_ports::filesystem::LocalFolderGuard as _;
    let guard = Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    guard.assert_local_folder(data).unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap());
    let credentials = wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem.as_ref().clone()),
        Box::new(credentials),
    ))
}

/// A data dir with `proj-none` (network none), `proj-full` (network
/// full) holding agent `disp1` (dispatcher) and `eng1` (engineer).
fn seeded() -> Scratch {
    use wefton_state_ports::store::InsertRecord;
    let data = scratch("data");
    let ports = state(&data);
    for (project, network) in [
        ("project_0000000000000000000000000000e001", "none"),
        ("project_0000000000000000000000000000f001", "full"),
    ] {
        let fields = std::collections::BTreeMap::from([
            ("name".into(), JsonValue::String(project.into())),
            (
                "policy".into(),
                JsonValue::Object(std::collections::BTreeMap::from([(
                    "sandbox".into(),
                    JsonValue::Object(std::collections::BTreeMap::from([(
                        "network".into(),
                        JsonValue::String(network.into()),
                    )])),
                )])),
            ),
        ]);
        ports
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields,
                },
            )
            .unwrap();
    }
    let project = ports
        .project_store("project_0000000000000000000000000000f001")
        .unwrap();
    for (agent, role) in [
        ("agent_0000000000000000000000000000d001", "dispatcher"),
        ("agent_0000000000000000000000000000e001", "engineer"),
    ] {
        project
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.into(),
                    fields: std::collections::BTreeMap::from([(
                        "role".into(),
                        JsonValue::String(role.into()),
                    )]),
                },
            )
            .unwrap();
    }
    data
}

/// A `full` project whose folder is a fresh repo holding `page.html`:
/// the canonicalized repo dir (for addresses) and the project id. The
/// repo nests in the data dir, so the scratch removes it with the test.
fn seed_repo_project(data: &Path, suffix: &str) -> (PathBuf, String) {
    use wefton_state_ports::store::InsertRecord;
    let repo = data.join("repos").join(format!("repo-{suffix}"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
    let repo = std::fs::canonicalize(&repo).unwrap();
    let project = format!("project_0000000000000000000000000000{suffix}");
    let fields = std::collections::BTreeMap::from([
        ("name".into(), JsonValue::String(project.clone())),
        (
            "repo".into(),
            JsonValue::String(repo.to_string_lossy().into_owned()),
        ),
        (
            "policy".into(),
            JsonValue::Object(std::collections::BTreeMap::from([(
                "sandbox".into(),
                JsonValue::Object(std::collections::BTreeMap::from([(
                    "network".into(),
                    JsonValue::String("full".into()),
                )])),
            )])),
        ),
    ]);
    state(data)
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.clone(),
                fields,
            },
        )
        .unwrap();
    (repo, project)
}

/// A placeholder replaced by a test-owned loopback listener for each run.
const CLOSED: &str = "http://[::1]:9/";

#[test]
fn it_web_fetch_refuses_ipv6_loopback_literals() {
    let data = scratch("literals");
    let v6 = std::net::TcpListener::bind("[::1]:0").unwrap();
    let v4 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    v6.set_nonblocking(true).unwrap();
    v4.set_nonblocking(true).unwrap();
    let (p6, p4) = (
        v6.local_addr().unwrap().port(),
        v4.local_addr().unwrap().port(),
    );
    for url in [
        format!("http://[::1]:{p6}/"),
        format!("http://[::ffff:127.0.0.1]:{p4}/"),
        format!("http://[::ffff:7f00:1]:{p4}/"),
        format!("http://127.0.0.1:{p4}/"),
        format!("http://0x7f000001:{p4}/"),
    ] {
        let out = run(&data, &["web", "fetch", &url], &[]);
        assert!(!out.ok, "{url} must be refused: {}", out.stdout);
        assert!(
            out.stderr.contains("network_denied"),
            "{url}: {}",
            out.stderr
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        v6.accept().is_err(),
        "the IPv6 loopback listener saw a connection"
    );
    assert!(
        v4.accept().is_err(),
        "the IPv4 loopback listener saw a connection"
    );
}

#[test]
fn it_web_fetch_honours_project_and_actor_flags() {
    let data = seeded();
    // --project names a `none` project: refused before any request.
    let out = run(
        &data,
        &[
            "web",
            "fetch",
            "--project",
            "project_0000000000000000000000000000e001",
            CLOSED,
        ],
        &[],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("network_denied") && out.stderr.contains("disabled"),
        "{}",
        out.stderr
    );
    // --actor names a dispatcher by its principal: no network.
    let out = run(
        &data,
        &[
            "web",
            "fetch",
            "--project=project_0000000000000000000000000000f001",
            "--actor",
            "agent:agent_0000000000000000000000000000d001",
            CLOSED,
        ],
        &[],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("network_denied") && out.stderr.contains("disabled"),
        "{}",
        out.stderr
    );
    // The flag wins over the environment.
    let out = run(
        &data,
        &[
            "web",
            "fetch",
            "--project",
            "project_0000000000000000000000000000e001",
            CLOSED,
        ],
        &[("WEFTON_PROJECT", "project_0000000000000000000000000000f001")],
    );
    assert!(out.stderr.contains("disabled"), "{}", out.stderr);
    // A flag without a value is a usage error, never skipped.
    let out = run(&data, &["web", "fetch", CLOSED, "--project="], &[]);
    assert!(
        !out.ok && out.stderr.contains("--project needs a value"),
        "{}",
        out.stderr
    );
}

#[test]
fn it_web_fetch_refuses_missing_project() {
    let data = seeded();
    let out = run(
        &data,
        &["web", "fetch", "--project", "no-such-project", CLOSED],
        &[],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("network_policy_unknown"),
        "{}",
        out.stderr
    );
    let out = run(
        &data,
        &["web", "fetch", CLOSED],
        &[("WEFTON_PROJECT", "no-such-project")],
    );
    assert!(
        out.stderr.contains("network_policy_unknown"),
        "{}",
        out.stderr
    );
}

#[test]
fn it_web_fetch_refuses_env_claimed_agent() {
    let data = seeded();
    for (key, value) in [
        ("WEFTON_AGENT_ID", "agent_0000000000000000000000000000d001"),
        ("WEFTON_AGENT", "agent_0000000000000000000000000000d001"),
        (
            "WEFTON_PRINCIPAL",
            "agent:agent_0000000000000000000000000000d001",
        ),
    ] {
        let out = run(
            &data,
            &["web", "fetch", CLOSED],
            &[
                ("WEFTON_PROJECT", "project_0000000000000000000000000000f001"),
                (key, value),
            ],
        );
        assert!(!out.ok);
        assert!(
            out.stderr.contains("identity_unconfirmed"),
            "{key}: {}",
            out.stderr
        );
        // The browser refuses it the same way.
        let out = run(
            &data,
            &["browser", "open", "https://example.com/"],
            &[
                ("WEFTON_PROJECT", "project_0000000000000000000000000000f001"),
                (key, value),
            ],
        );
        assert!(
            out.stderr.contains("identity_unconfirmed"),
            "{key}: {}",
            out.stderr
        );
    }
}

#[test]
fn it_browser_open_honours_project_flag() {
    let data = seeded();
    // A human with a `full` project opens this machine's own pages:
    // the policy allows the loopback address, and the launch reaches
    // the download question (refused here: no terminal may answer, and
    // nothing is downloaded).
    let out = run(
        &data,
        &["browser", "open", CLOSED],
        &[
            ("WEFTON_PROJECT", "project_0000000000000000000000000000f001"),
            ("WEFTON_ACTOR", "human:alice"),
        ],
    );
    assert!(!out.ok, "no terminal answers: {}", out.stderr);
    assert!(
        out.stderr.contains("download_consent_required"),
        "the launch asks first: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("chrome-headless-shell")
            && out.stderr.contains("storage.googleapis.com"),
        "the notice names the download: {}",
        out.stderr
    );
    assert!(
        !data.join("browser-bin").exists(),
        "nothing is downloaded without the person's yes"
    );
    // --project selects the policy and the space: a page inside the
    // proj-none space is accepted and the launch reaches the program
    // check (an unverified stand-in file here, so nothing starts).
    let binary = wefton::browser_bin::binary_path(&data);
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"not the pinned browser").unwrap();
    let space =
        wefton::web_fetch::space_key(Some("project_0000000000000000000000000000e001"), None);
    let root = wefton::web_fetch::space_dir(&data, &space);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("page.html"), "<title>p</title>").unwrap();
    let page = format!("file://{}/page.html", root.display());
    let out = run(
        &data,
        &[
            "browser",
            "open",
            &page,
            "--project",
            "project_0000000000000000000000000000e001",
        ],
        &[],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("engine_unavailable") && !out.stderr.contains("network_denied"),
        "{}",
        out.stderr
    );
    // A dangling link in that space is refused before any launch.
    std::os::unix::fs::symlink(data.join("missing.html"), root.join("dangling.html")).unwrap();
    let dangling = format!("file://{}/dangling.html", root.display());
    let out = run(
        &data,
        &[
            "browser",
            "open",
            &dangling,
            "--project",
            "project_0000000000000000000000000000e001",
        ],
        &[],
    );
    assert!(out.stderr.contains("network_denied"), "{}", out.stderr);
}

#[test]
fn it_web_fetch_ignores_proxy_environment() {
    // A proxy named in the environment would connect on the fetcher's
    // behalf to any address, checked or not. The fetch never uses one:
    // the local listener named as the proxy must see no connection. The
    // `.localhost` name is refused before any lookup, so the test owns
    // its resolution and never touches the host resolver.
    let data = scratch("proxy");
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let env: Vec<(&str, &str)> = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ]
    .into_iter()
    .map(|key| (key, proxy_url.as_str()))
    .collect();
    let out = run(
        &data,
        &["web", "fetch", "http://wefton-proxy-probe.localhost/"],
        &env,
    );
    assert!(!out.ok, "{}", out.stdout);
    assert!(
        out.stderr.contains("network_denied"),
        "the local name is refused up front: {}",
        out.stderr
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        proxy.accept().is_err(),
        "the proxy from the environment received the request: {}",
        out.stderr
    );
}

#[test]
fn it_browser_open_asks_before_any_download() {
    // No project, no terminal: a space-local page reaches the launch,
    // which names the download and refuses. Nothing is downloaded.
    let data = seeded();
    let space = wefton::web_fetch::space_key(None, None);
    let root = wefton::web_fetch::space_dir(&data, &space);
    std::fs::create_dir_all(&root).unwrap();
    let page = root.join("page.html");
    std::fs::write(&page, "<title>local</title>").unwrap();
    let address = format!("file://{}", page.display());
    let out = run(&data, &["browser", "open", &address], &[]);
    assert!(!out.ok, "no terminal answers: {}", out.stderr);
    assert!(
        out.stderr.contains("download_consent_required")
            && out.stderr.contains("chrome-headless-shell")
            && out.stderr.contains("storage.googleapis.com")
            && out.stderr.contains("243 MB"),
        "the notice names the download before the refusal: {}",
        out.stderr
    );
    assert!(
        !data.join("browser-bin").exists(),
        "nothing is downloaded without the person's yes"
    );
}

#[test]
fn it_browser_open_agent_keeps_the_strict_check() {
    // An agent with a `full` project keeps the one strict check: the
    // loopback address is blocked, whatever the project's network.
    let data = seeded();
    let out = run(
        &data,
        &[
            "browser",
            "open",
            "--project=project_0000000000000000000000000000f001",
            "--actor",
            "agent:agent_0000000000000000000000000000e001",
            CLOSED,
        ],
        &[],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("network_denied") && out.stderr.contains("blocked"),
        "the strict check refuses the agent's loopback: {}",
        out.stderr
    );
}

#[test]
fn it_browser_open_person_opens_project_file() {
    // A human with a `full` project opens a project file: the policy
    // allows it and the launch reaches the download question (refused
    // here: no terminal may answer, and nothing is downloaded).
    let data = seeded();
    let (repo, project) = seed_repo_project(&data, "f002");
    let address = format!("file://{}/page.html", repo.display());
    let out = run(
        &data,
        &["browser", "open", &address, "--project", &project],
        &[("WEFTON_ACTOR", "human:alice")],
    );
    assert!(!out.ok, "no terminal answers: {}", out.stderr);
    assert!(
        out.stderr.contains("download_consent_required"),
        "the project file reaches the launch: {}",
        out.stderr
    );
    assert!(
        !data.join("browser-bin").exists(),
        "nothing is downloaded without the person's yes"
    );
}

#[test]
fn it_browser_open_project_file_refusals_name_the_reason() {
    let data = seeded();
    let (repo, project) = seed_repo_project(&data, "f003");
    std::fs::write(repo.join("secret.txt"), "do not show").unwrap();
    std::fs::write(
        data.join("red-list.txt"),
        format!("{}/secret.txt\n", repo.display()),
    )
    .unwrap();
    let open = |address: &str| {
        run(
            &data,
            &["browser", "open", address, "--project", &project],
            &[("WEFTON_ACTOR", "human:alice")],
        )
    };
    // A protected file stays refused.
    let out = open(&format!("file://{}/secret.txt", repo.display()));
    assert!(!out.ok);
    assert!(
        out.stderr.contains("file_protected"),
        "protected files stay refused: {}",
        out.stderr
    );
    // A link inside a project page names the space's project view,
    // not the project's folder: it refuses as protected like the
    // direct open, instead of failing in the engine.
    let actor = "human:alice";
    let space = wefton::web_fetch::space_dir(
        &data,
        &wefton::web_fetch::space_key(Some(&project), Some(actor)),
    );
    let out = run(
        &data,
        &[
            "browser",
            "open",
            &format!("file://{}/secret.txt", space.join("project").display()),
            "--project",
            &project,
            "--actor",
            actor,
        ],
        &[("WEFTON_ACTOR", actor)],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("file_protected"),
        "a link to a protected file names the list: {}",
        out.stderr
    );
    // Outside the project and the space: outside, not the network.
    let out = open("file:///etc/hostname");
    assert!(!out.ok);
    assert!(
        out.stderr.contains("file_outside_project"),
        "outside files name the reason: {}",
        out.stderr
    );
    // Below the project but missing: missing, not outside.
    let out = open(&format!("file://{}/gone.html", repo.display()));
    assert!(!out.ok);
    assert!(
        out.stderr.contains("file_missing"),
        "missing files name the reason: {}",
        out.stderr
    );
    // A project with no folder on this machine: no project file opens.
    let out = run(
        &data,
        &[
            "browser",
            "open",
            "file:///etc/hostname",
            "--project",
            "project_0000000000000000000000000000f001",
        ],
        &[("WEFTON_ACTOR", "human:alice")],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("file_no_project_folder"),
        "a folder-less project names the reason: {}",
        out.stderr
    );
}

#[test]
fn it_browser_open_person_lan_address_names_the_rule() {
    // A human with a `full` project opens loopback and public pages;
    // a LAN address names the loopback rule instead of the network.
    let data = seeded();
    let out = run(
        &data,
        &[
            "browser",
            "open",
            "http://192.168.1.1/",
            "--project",
            "project_0000000000000000000000000000f001",
        ],
        &[("WEFTON_ACTOR", "human:alice")],
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("address_not_local") && out.stderr.contains("loopback"),
        "the LAN refusal names the rule: {}",
        out.stderr
    );
}

#[test]
fn it_browser_open_guesses_project_from_folder() {
    // A human inside the project folder, without --project, runs under
    // the project's setting: the loopback address reaches the launch.
    // A folder two projects share names both instead.
    let data = seeded();
    let (repo, project) = seed_repo_project(&data, "f004");
    let out = run_in(
        &data,
        &["browser", "open", CLOSED],
        &[("WEFTON_ACTOR", "human:alice")],
        Some(&repo),
    );
    assert!(!out.ok, "no terminal answers: {}", out.stderr);
    assert!(
        out.stderr.contains("download_consent_required"),
        "the folder's project allows the loopback address: {}",
        out.stderr
    );
    assert!(
        !data.join("browser-bin").exists(),
        "nothing is downloaded without the person's yes"
    );
    // A second project over the same folder: the open names the tie.
    seed_repo_project_same(&data, "f005", &repo);
    let out = run_in(
        &data,
        &["browser", "open", CLOSED],
        &[("WEFTON_ACTOR", "human:alice")],
        Some(&repo),
    );
    assert!(!out.ok);
    assert!(
        out.stderr.contains("several projects") && out.stderr.contains(&project),
        "the tie names the projects: {}",
        out.stderr
    );
}

#[test]
fn it_browser_verbs_guess_project_from_folder() {
    // snap, find, act, shot and close in a project folder, without
    // --project, drive the same space the folder's open started: each
    // reaches into a session planted in the project's space (a dead
    // session is cleaned up there; outside the folder the same verbs
    // find no browser and the plant survives), and close ends it
    // truthfully: closed once, then nothing left to close.
    use std::os::unix::fs::PermissionsExt as _;
    let data = seeded();
    let (repo, project) = seed_repo_project(&data, "f010");
    // The actor flag pins the actor half of the space key; the folder
    // guess (no --project anywhere) provides the project half.
    let space = wefton::web_fetch::space_key(Some(&project), Some("human:alice"));
    let root = data.join("browser").join(&space);
    std::fs::create_dir_all(&root).unwrap();
    let control = data.join("browser-control").join(&space);
    std::fs::create_dir_all(&control).unwrap();
    let session = control.join("session.json");
    let plant = || {
        std::fs::write(
            &session,
            serde_json::json!({
                "space": space,
                "space_root": root.to_string_lossy(),
                "network": "full",
                "profile": root.join("profile").to_string_lossy(),
                "cdp_sock": wefton::browser_session::sock_path_for(&data, &space).to_string_lossy(),
                "cdp_token": "0123456789abcdef",
            })
            .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&session, std::fs::Permissions::from_mode(0o600)).unwrap();
    };
    let human = [("WEFTON_ACTOR", "human:alice")];
    plant();
    let outside = run_in(
        &data,
        &["browser", "snap", "--actor", "human:alice"],
        &human,
        Some(&data),
    );
    assert!(
        outside.stderr.contains("No browser is open"),
        "outside the folder snap finds no browser: {}",
        outside.stderr
    );
    assert!(session.exists(), "outside touches nothing");
    for verb in [
        &["browser", "snap", "--actor", "human:alice"][..],
        &["browser", "find", "shop", "--actor", "human:alice"][..],
        &[
            "browser",
            "act",
            "e1",
            "click",
            "x",
            "--actor",
            "human:alice",
        ][..],
        &["browser", "shot", "--actor", "human:alice"][..],
    ] {
        plant();
        let inside = run_in(&data, verb, &human, Some(&repo));
        assert!(
            !inside.ok && !session.exists(),
            "in the folder {verb:?} reaches into the project's session: {}",
            inside.stderr
        );
    }
    plant();
    let closed = run_in(
        &data,
        &["browser", "close", "--actor", "human:alice"],
        &human,
        Some(&repo),
    );
    assert!(
        closed.ok && closed.stdout.contains("\"closed\":true"),
        "close ends the folder's browser: {} {}",
        closed.stdout,
        closed.stderr
    );
    assert!(!session.exists(), "close removes the session");
    let closed = run_in(
        &data,
        &["browser", "close", "--actor", "human:alice"],
        &human,
        Some(&repo),
    );
    assert!(
        closed.ok && closed.stdout.contains("\"closed\":false"),
        "close says when nothing runs: {} {}",
        closed.stdout,
        closed.stderr
    );
}

#[test]
fn it_browser_verbs_name_a_shared_folder_tie() {
    // A folder two projects share: snap and close name both, exactly
    // as open does, instead of driving the default space.
    let data = seeded();
    let (repo, project) = seed_repo_project(&data, "f011");
    seed_repo_project_same(&data, "f012", &repo);
    let human = [("WEFTON_ACTOR", "human:alice")];
    let snap = run_in(&data, &["browser", "snap"], &human, Some(&repo));
    assert!(
        !snap.ok && snap.stderr.contains("several projects") && snap.stderr.contains(&project),
        "snap names the tie: {}",
        snap.stderr
    );
    let closed = run_in(&data, &["browser", "close"], &human, Some(&repo));
    assert!(
        !closed.ok
            && closed.stderr.contains("several projects")
            && closed.stderr.contains(&project),
        "close names the tie: {}",
        closed.stderr
    );
}

/// A second `full` project over an existing repo folder (for ties).
fn seed_repo_project_same(data: &Path, suffix: &str, repo: &Path) {
    use wefton_state_ports::store::InsertRecord;
    let project = format!("project_0000000000000000000000000000{suffix}");
    let fields = std::collections::BTreeMap::from([
        ("name".into(), JsonValue::String(project.clone())),
        (
            "repo".into(),
            JsonValue::String(repo.to_string_lossy().into_owned()),
        ),
        (
            "policy".into(),
            JsonValue::Object(std::collections::BTreeMap::from([(
                "sandbox".into(),
                JsonValue::Object(std::collections::BTreeMap::from([(
                    "network".into(),
                    JsonValue::String("full".into()),
                )])),
            )])),
        ),
    ]);
    state(data)
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project,
                fields,
            },
        )
        .unwrap();
}

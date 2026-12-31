//! The installed program built with its browser, from a person's
//! terminal: it opens a page of a local HTTP server and project files —
//! one in the project root, one in a subfolder beside a picture, one
//! with a space in its name — `snap` shows their text, a protected file
//! beside them stays unreadable, `close` ends the engine. Before the
//! watchdog knew the built-in launch, every open from a terminal waited
//! the 30 s readiness wait and failed; then project files read failed
//! because the workspace was re-mounted over the project view. No test
//! saw either because no test runs the engine-linked program. This one
//! does: it runs in the engine workspace (`cargo test` there builds
//! `wefton` with the engine linked), the same binary the release run
//! builds.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_foundation::core_error::JsonValue;

fn wefton_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

/// Quote one word for Bourne shell: temp dirs may carry spaces.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// A test directory removed when the test ends, on every path.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "wefton-engine-pty-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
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

/// A `full` project over `repo`: the id. The person's browser opens
/// loopback pages and project files under it.
fn seed_full_project(data: &Path, repo: &Path) -> String {
    use wefton_state_ports::store::InsertRecord;
    let project = "project_0000000000000000000000000000e901";
    let fields = std::collections::BTreeMap::from([
        ("name".into(), JsonValue::String(project.into())),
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
                id: project.into(),
                fields,
            },
        )
        .unwrap();
    project.to_owned()
}

/// A loopback HTTP server that answers every connection with `body` (at
/// most 32 of them, then it goes quiet). One thread; the test process
/// ending ends it.
fn serve_http(body: String) -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for _ in 0..32 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
            let mut request = [0_u8; 8192];
            use std::io::Read as _;
            let _ = stream.read(&mut request);
            let reply = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            use std::io::Write as _;
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    addr
}

struct Run {
    ok: bool,
    out: String,
}

/// One `wefton` command line from a terminal: `script(1)` gives it a pty
/// for its standard streams, as a person's terminal does. A person asks
/// (no agent identity anywhere), and no proxy may divert loopback. The
/// person stands in `cwd`: the home folder, or the project folder when
/// no `--project` names it.
fn run_terminal(home: &Path, data: &Path, cwd: &Path, words: &[&str]) -> Run {
    let mut line = format!("{} ", sh_quote(&wefton_bin().to_string_lossy()));
    for word in words {
        line.push_str(&sh_quote(word));
        line.push(' ');
    }
    line.push_str(&format!("--data-dir {}", sh_quote(&data.to_string_lossy())));
    let mut command = std::process::Command::new("script");
    command
        .args(["-qec", &line, "/dev/null"])
        .env("HOME", home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_ACTOR", "human:alice")
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    for key in [
        "WEFTON_PROJECT",
        "WEFTON_PROJECT_ID",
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
    let output = command.output().expect("script(1) runs under a pty");
    let mut out = String::from_utf8_lossy(&output.stdout).into_owned();
    out.push_str(&String::from_utf8_lossy(&output.stderr));
    Run {
        ok: output.status.success(),
        out,
    }
}

/// True while a `wefton --wefton-browser-engine` worker runs. Read-only:
/// the test never signals a process.
fn engine_running() -> bool {
    let me = std::process::id();
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in proc.flatten().take(65537) {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        if cmdline
            .split(|byte| *byte == 0)
            .any(|arg| arg == b"--wefton-browser-engine")
        {
            return true;
        }
    }
    false
}

#[test]
fn engine_opens_localhost_and_project_file_from_a_terminal() {
    let bwrap = std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !bwrap {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref(),
            Ok("1")
        );
        eprintln!("SKIPPED: no bwrap on PATH for the browser sandbox");
        return;
    }
    // The tested program must have its browser linked in; without it
    // this test cannot run and fails loudly, never silently.
    let version = std::process::Command::new(wefton_bin())
        .args(["version", "--json"])
        .output()
        .expect("the engine program answers version");
    let text = String::from_utf8_lossy(&version.stdout).into_owned();
    assert!(
        text.contains("\"builtIn\": true"),
        "the tested program has its browser linked in: {text}"
    );
    const HTTP_TEXT: &str = "localhost harvest moon 4815";
    const FILE_TEXT: &str = "project file juniper 9274";
    const SUB_TEXT: &str = "subfolder picture frame 1357";
    const SPACED_TEXT: &str = "spaced name willow 2468";
    let home = Scratch::new("home");
    let data = home.path.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let repo = home.path.join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::write(
        repo.join("page.html"),
        format!("<html><body><h1>{FILE_TEXT}</h1></body></html>"),
    )
    .unwrap();
    std::fs::write(
        repo.join("sub").join("pic.html"),
        format!("<html><body><p>{SUB_TEXT}</p><img src=\"pic.png\" alt=\"subpic\"></body></html>"),
    )
    .unwrap();
    // A real 1x1 PNG beside the subfolder page, for its subresource.
    const PIC: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 0, 1, 0, 0, 5, 0, 1,
        13, 10, 45, 180, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    std::fs::write(repo.join("sub").join("pic.png"), PIC).unwrap();
    std::fs::write(
        repo.join("my page.html"),
        format!("<html><body><p>{SPACED_TEXT}</p></body></html>"),
    )
    .unwrap();
    std::fs::write(repo.join("secret.txt"), "do not show").unwrap();
    let repo = std::fs::canonicalize(&repo).unwrap();
    // The person's own red-list file protects one project file.
    std::fs::write(
        data.join("red-list.txt"),
        format!("{}/secret.txt\n", repo.display()),
    )
    .unwrap();
    let project = seed_full_project(&data, &repo);
    let http = serve_http(format!("<html><body><p>{HTTP_TEXT}</p></body></html>"));

    // A page of a local HTTP server, from a terminal.
    let page = format!("http://127.0.0.1:{}/", http.port());
    let opened = run_terminal(
        &home,
        &data,
        &home,
        &["browser", "open", &page, "--project", &project],
    );
    assert!(opened.ok, "open of a localhost page: {}", opened.out);
    let snap = run_terminal(
        &home,
        &data,
        &home,
        &["browser", "snap", "--project", &project],
    );
    assert!(
        snap.ok && snap.out.contains(HTTP_TEXT),
        "snap shows the localhost page: {}",
        snap.out
    );

    // A file of the project root, in the same browser.
    let file_url = format!("file://{}/page.html", repo.display());
    let opened = run_terminal(
        &home,
        &data,
        &home,
        &["browser", "open", &file_url, "--project", &project],
    );
    assert!(opened.ok, "open of a project file: {}", opened.out);
    let snap = run_terminal(
        &home,
        &data,
        &home,
        &["browser", "snap", "--project", &project],
    );
    assert!(
        snap.ok && snap.out.contains(FILE_TEXT),
        "snap shows the project file: {}",
        snap.out
    );

    // From the project folder, as a person, without --project: a file in
    // a subfolder beside a picture, and a name with a space.
    let sub_url = format!("file://{}/sub/pic.html", repo.display());
    let opened = run_terminal(&home, &data, &repo, &["browser", "open", &sub_url]);
    assert!(opened.ok, "open of a subfolder file: {}", opened.out);
    let snap = run_terminal(&home, &data, &repo, &["browser", "snap"]);
    assert!(
        snap.ok && snap.out.contains(SUB_TEXT),
        "snap shows the subfolder file: {}",
        snap.out
    );
    let spaced_url = format!("file://{}/my page.html", repo.display());
    let opened = run_terminal(&home, &data, &repo, &["browser", "open", &spaced_url]);
    assert!(opened.ok, "open of a spaced name: {}", opened.out);
    let snap = run_terminal(&home, &data, &repo, &["browser", "snap"]);
    assert!(
        snap.ok && snap.out.contains(SPACED_TEXT),
        "snap shows the spaced name: {}",
        snap.out
    );

    // A protected file beside them stays unreadable: the open is refused
    // (and the sandbox covers it where it is not).
    let env_url = format!("file://{}/secret.txt", repo.display());
    let opened = run_terminal(
        &home,
        &data,
        &repo,
        &["browser", "open", &env_url, "--project", &project],
    );
    assert!(
        !opened.ok && opened.out.to_lowercase().contains("protected"),
        "a protected file is refused: {}",
        opened.out
    );

    // Close ends the engine: nothing answers and no worker runs.
    let closed = run_terminal(
        &home,
        &data,
        &home,
        &["browser", "close", "--project", &project],
    );
    assert!(
        closed.ok && closed.out.contains("\"closed\":true"),
        "close says it closed: {}",
        closed.out
    );
    let snap = run_terminal(
        &home,
        &data,
        &home,
        &["browser", "snap", "--project", &project],
    );
    assert!(
        !snap.ok && snap.out.contains("No browser is open"),
        "no browser answers after close: {}",
        snap.out
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while engine_running() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!engine_running(), "close ends the engine worker");
    eprintln!("terminal browser ran {}", wefton_bin().display());
}

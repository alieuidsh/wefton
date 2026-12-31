//! Drive the installed command against a local release and the real installer.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wefton_foundation::sha256_hex;

const PROGRAM: &str = env!("CARGO_BIN_EXE_wefton");
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const NEW: &str = "99.10.0";
const INSTALLER: &[u8] = include_bytes!("../../../../install.sh");
const REPLACEMENT: &[u8] = b"#!/bin/sh\nprintf '%s\\n' 'replacement wefton'\n";

struct Installation {
    root: tempfile::TempDir,
    prefix: PathBuf,
    program: PathBuf,
    record: PathBuf,
    scratch: PathBuf,
    data: PathBuf,
}

fn digest(path: &Path) -> String {
    wefton::browser_bin::sha256_file(path).unwrap()
}

fn original_digest() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| digest(Path::new(PROGRAM))).as_str()
}

impl Installation {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let prefix = root.path().canonicalize().unwrap().join("custom prefix");
        let program = prefix.join("bin/wefton");
        let record = prefix.join("share/wefton/installed");
        let scratch = root.path().join("scratch");
        let data = root.path().join("data");
        for dir in [
            program.parent().unwrap(),
            record.parent().unwrap(),
            &scratch,
            &data,
        ] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .unwrap();
        }
        fs::hard_link(PROGRAM, &program)
            .or_else(|_| fs::copy(PROGRAM, &program).map(|_| ()))
            .unwrap();
        fs::write(
            &record,
            format!("{}  {}\n", original_digest(), program.display()),
        )
        .unwrap();
        Self {
            root,
            prefix,
            program,
            record,
            scratch,
            data,
        }
    }

    fn run(&self, port: u16, args: &[&str], environment: &[(&str, &str)]) -> Output {
        let mut command = wefton_testkit::command_from("/bin/sh");
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", &self.scratch)
            .env("WEFTON_DATA_DIR", &self.data)
            .env("WEFTON_TEST_SIGNED_FETCH_PORT", port.to_string())
            .envs(environment.iter().copied())
            .current_dir(self.root.path())
            .args(["-c", "umask 0002; exec \"$@\"", "update-test"])
            .arg(&self.program)
            .arg("update")
            .args(args);
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(35))
                .expect("run the installed wefton update");
        assert_eq!(
            fs::read_dir(&self.scratch).unwrap().count(),
            0,
            "{output:?}"
        );
        output
    }

    /// Run one shell line exactly as the person would paste it: the same
    /// environment as [`Installation::run`], stdout and stderr captured.
    /// For the printed-command class check.
    fn run_shell(&self, port: u16, line: &str, environment: &[(&str, &str)]) -> Output {
        let mut command = wefton_testkit::command_from("/bin/sh");
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", &self.scratch)
            .env("WEFTON_DATA_DIR", &self.data)
            .env("WEFTON_TEST_SIGNED_FETCH_PORT", port.to_string())
            .envs(environment.iter().copied())
            .current_dir(self.root.path())
            .args(["-c", &format!("umask 0002; {line}")]);
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(35))
                .expect("run the pasted wefton update command");
        assert_eq!(
            fs::read_dir(&self.scratch).unwrap().count(),
            0,
            "{output:?}"
        );
        output
    }

    fn old_program_stands(&self) {
        assert_eq!(digest(&self.program), original_digest());
    }
}

struct Release {
    archive: String,
    bytes: Vec<u8>,
    sums: String,
}

impl Release {
    fn new(version: &str) -> Self {
        let top = format!("wefton-{version}-x86_64-unknown-linux-gnu");
        let archive = format!("{top}.tar.gz");
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gzip);
        let mut entry = tar::Header::new_gnu();
        entry.set_size(REPLACEMENT.len() as u64);
        entry.set_mode(0o755);
        tar.append_data(&mut entry, format!("{top}/bin/wefton"), REPLACEMENT)
            .unwrap();
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let sums = format!(
            "{}  {archive}\n{} *install.sh\n",
            sha256_hex(&bytes),
            sha256_hex(INSTALLER)
        );
        Self {
            archive,
            bytes,
            sums,
        }
    }

    fn serve(self, fault: Fault) -> Server {
        Server::start(move |name| {
            match name {
            "SHA256SUMS" if fault == Fault::Redirect => {
                b"HTTP/1.1 302 Found\r\nLocation: https://example.com/payload\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            }
            "SHA256SUMS" => {
                let mut sums = self.sums.clone();
                if fault == Fault::Duplicate {
                    sums.push_str(&format!("{}  install.sh\n", sha256_hex(INSTALLER)));
                }
                body(sums.as_bytes(), 0)
            }
            "install.sh" if fault == Fault::Script => body(b"#!/bin/sh\nexit 0\n", 0),
            "install.sh" => body(INSTALLER, 0),
            name if name == self.archive => match fault {
                Fault::Archive => body(b"corrupted archive", 0),
                Fault::Cut => body(&self.bytes[..self.bytes.len() / 2], self.bytes.len()),
                _ => body(&self.bytes, 0),
            },
            _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        }
        })
    }
}

#[derive(PartialEq, Eq)]
enum Fault {
    None,
    Archive,
    Script,
    Duplicate,
    Redirect,
    Cut,
}

fn body(bytes: &[u8], missing: usize) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len() + missing,
    )
    .into_bytes();
    response.extend_from_slice(bytes);
    response
}

struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(respond: impl Fn(&str) -> Vec<u8> + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_requests = Arc::clone(&requests);
        let worker_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(40);
            while !worker_stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket
                            .set_read_timeout(Some(Duration::from_secs(3)))
                            .unwrap();
                        socket
                            .set_write_timeout(Some(Duration::from_secs(3)))
                            .unwrap();
                        let mut request = String::new();
                        let _ = BufReader::new((&mut socket).take(4096)).read_line(&mut request);
                        if let Some(name) =
                            request.split_ascii_whitespace().nth(1).and_then(|path| {
                                path.strip_prefix("/alieuidsh/wefton/releases/latest/download/")
                            })
                        {
                            worker_requests.lock().unwrap().push(name.into());
                            let _ = socket.write_all(&respond(name));
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("accept release request: {error}"),
                }
            }
        });
        Self {
            port,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn result(output: Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refused(output: Output, text: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(text),
        "{output:?}"
    );
}

#[test]
fn update_installs_new_release_at_its_current_prefix() {
    let install = Installation::new();
    fs::write(install.data.join("personal-file"), b"keep").unwrap();
    let release = Release::new(NEW);
    let name = release.archive.clone();
    let server = release.serve(Fault::None);
    let checked = result(install.run(server.port, &["--check", "--json"], &[]));
    assert_eq!(checked["status"], "available");
    assert_eq!(checked["currentVersion"], CURRENT);
    assert_eq!(checked["latestVersion"], NEW);
    assert_eq!(server.requests(), ["SHA256SUMS"]);
    install.old_program_stands();
    let updated = result(install.run(server.port, &["--json", "--actor", "human:tester"], &[]));
    assert_eq!(updated["status"], "updated");
    assert_eq!(updated["currentVersion"], CURRENT);
    assert_eq!(updated["latestVersion"], NEW);
    assert!(
        updated["message"]
            .as_str()
            .unwrap()
            .contains("until then it cannot start new turns")
    );
    assert_eq!(
        server.requests(),
        ["SHA256SUMS", "SHA256SUMS", "install.sh", &name]
    );
    assert_eq!(fs::read(&install.program).unwrap(), REPLACEMENT);
    assert_eq!(
        fs::read_to_string(&install.record).unwrap(),
        format!(
            "{}  {}\n",
            sha256_hex(REPLACEMENT),
            install.program.display()
        ),
    );
    assert_eq!(
        fs::read(install.data.join("personal-file")).unwrap(),
        b"keep"
    );
    assert!(!install.root.path().join(".local/bin/wefton").exists());
    // With no wefton state on the machine, the update leaves no
    // audit trail behind and creates none.
    assert!(!install.data.join("wefton.db").exists());
    assert!(!install.data.join("audit.log").exists());
}

#[test]
fn update_same_and_older_versions_fetch_only_sums() {
    let install = Installation::new();
    for (version, expected) in [(CURRENT, "already_newest"), ("0.0.1", "installed_newer")] {
        let server = Release::new(version).serve(Fault::None);
        let checked = result(install.run(server.port, &["--json"], &[]));
        assert_eq!(checked["status"], expected);
        assert_eq!(checked["currentVersion"], CURRENT);
        assert_eq!(checked["latestVersion"], version);
        assert_eq!(server.requests(), ["SHA256SUMS"]);
        install.old_program_stands();
    }
}

#[test]
fn update_reports_no_release_published_yet() {
    let install = Installation::new();
    let server = Server::start(|_| {
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
    });
    for args in [&["--check", "--json"][..], &["--json"][..]] {
        let output = result(install.run(server.port, args, &[]));
        assert_eq!(output["status"], "no_release");
        assert!(
            output["message"]
                .as_str()
                .unwrap()
                .contains("no release published yet")
        );
        install.old_program_stands();
    }
    assert_eq!(server.requests(), ["SHA256SUMS", "SHA256SUMS"]);

    let gone = Server::start(|_| {
        b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
    });
    let output = install.run(gone.port, &["--check"], &[]);
    refused(output, "Could not download SHA256SUMS");
    install.old_program_stands();
}

#[test]
fn update_download_stage_is_private_with_group_write_umask() {
    let install = Installation::new();
    let scratch = install.scratch.clone();
    let mode = Arc::new(AtomicU32::new(0));
    let observed = Arc::clone(&mode);
    let sums = Release::new(NEW).sums;
    let server = Server::start(move |_| {
        if let Some(Ok(entry)) = fs::read_dir(&scratch).unwrap().next() {
            let mode = entry.metadata().unwrap().permissions().mode();
            observed.store(mode & 0o777, Ordering::Relaxed);
        }
        body(sums.as_bytes(), 0)
    });
    assert_eq!(
        result(install.run(server.port, &["--check", "--json"], &[]))["status"],
        "available",
    );
    assert_eq!(mode.load(Ordering::Relaxed), 0o700, "download stage mode");
}

#[test]
fn update_refuses_a_bad_archive_script_duplicate_redirect_or_cut() {
    let install = Installation::new();
    for (fault, text, count) in [
        (Fault::Archive, "Checksum mismatch for wefton-", 3),
        (Fault::Script, "Checksum mismatch for install.sh", 2),
        (Fault::Duplicate, "one valid checksum for install.sh", 1),
        (Fault::Redirect, "http_redirect_refused", 1),
        (Fault::Cut, "Could not download wefton-", 3),
    ] {
        let server = Release::new(NEW).serve(fault);
        let before = fs::read(&install.record).unwrap();
        let output = install.run(server.port, &["--json", "--actor", "human:tester"], &[]);
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Nothing was changed"),
            "{output:?}"
        );
        refused(output, text);
        assert_eq!(server.requests().len(), count, "{text}");
        assert_eq!(fs::read(&install.record).unwrap(), before);
        install.old_program_stands();
    }
}

// One installer test pins the 404 as a download failure, but
// "no release published yet" is not an error: exit 0, the
// text in both languages, nothing installed, nothing recorded.
#[test]
fn update_reports_a_release_that_is_not_published() {
    let install = Installation::new();
    let before = fs::read(&install.record).unwrap();
    let server = Server::start(|_| {
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
    });
    let output = result(install.run(server.port, &["--json"], &[]));
    assert_eq!(output["status"], "no_release");
    assert!(
        output["message"]
            .as_str()
            .unwrap()
            .contains("no release published yet"),
        "{output:?}"
    );
    assert_eq!(output["messageZhTw"], "尚未發布任何版本");
    assert_eq!(server.requests(), ["SHA256SUMS"]);
    assert_eq!(fs::read(&install.record).unwrap(), before);
    install.old_program_stands();

    let text = install.run(server.port, &[], &[]);
    assert!(text.status.success(), "{text:?}");
    let shown = String::from_utf8_lossy(&text.stdout);
    assert!(shown.contains("no release published yet"), "{text:?}");
    assert!(shown.contains("尚未發布任何版本"), "{text:?}");
    assert_eq!(fs::read(&install.record).unwrap(), before);
    install.old_program_stands();
}

#[test]
fn update_recovers_after_offline_and_read_only_prefix() {
    let install = Installation::new();
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    refused(
        install.run(port, &["--json"], &[]),
        "update_download_failed",
    );
    let server = Release::new(NEW).serve(Fault::None);
    let record_dir = install.record.parent().unwrap();
    let bin = install.program.parent().unwrap();
    for directory in [install.prefix.as_path(), bin, record_dir] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o500)).unwrap();
    }
    let output = install.run(server.port, &["--json", "--actor", "human:tester"], &[]);
    for directory in [install.prefix.as_path(), bin, record_dir] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    refused(output, "update_install_failed");
    install.old_program_stands();
    assert_eq!(
        result(install.run(server.port, &["--json", "--actor", "human:tester"], &[]))["status"],
        "updated"
    );
}

#[test]
fn update_refuses_sandbox_host_worker_and_missing_install_record_without_network() {
    let install = Installation::new();
    let server = Release::new(NEW).serve(Fault::None);
    refused(
        install.run(server.port, &["--json"], &[("WEFTON_SANDBOX", "1")]),
        "sandbox_person_refused",
    );
    refused(
        install.run(server.port, &["--json"], &[("WEFTON_AGENT_ID", "worker")]),
        "update_person_only",
    );
    fs::remove_file(&install.record).unwrap();
    refused(
        install.run(server.port, &["--check", "--json"], &[]),
        "update_not_installed",
    );
    // The refused agent fetched the version compare (read-only)
    // before the install gate stopped it.
    assert_eq!(server.requests(), ["SHA256SUMS"]);
    install.old_program_stands();
}

#[test]
fn w15_update_refuses_install_to_leader_with_live_lease() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort as _};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    let install = Installation::new();
    let project = "update-project";
    let project_dir = install.data.join("projects").join(project);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&project_dir)
        .unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: project_dir,
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 4 * 1024 * 1024,
    });
    let expiry = wefton_agents::lease_store::lease_time_text(
        std::time::SystemTime::now() + Duration::from_secs(60),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("holderId".into(), JsonValue::String("leader".into())),
                    ("expiresAt".into(), JsonValue::String(expiry)),
                ]
                .into(),
            },
        )
        .unwrap();
    let server = Release::new(NEW).serve(Fault::None);
    let leader = [("WEFTON_PROJECT", project), ("WEFTON_AGENT_ID", "leader")];
    // The read-only check stays open to every caller.
    assert_eq!(
        result(install.run(server.port, &["--check", "--json"], &leader))["status"],
        "available"
    );
    refused(
        install.run(
            server.port,
            &["--check", "--json"],
            &[
                ("WEFTON_PROJECT", project),
                ("WEFTON_AGENT_ID", "leader"),
                ("WEFTON_WORKER_MODE", "1"),
            ],
        ),
        "sandbox_person_refused",
    );
    // Installing is a person's act even for a leader with a live
    // lease; the refusal names the command for the person.
    let output = install.run(server.port, &["--json"], &leader);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(stderr.contains("update_person_only"), "{stderr}");
    assert!(
        stderr.contains("wefton update --json --actor human:<name>"),
        "{stderr}"
    );
    install.old_program_stands();
    assert_eq!(server.requests(), ["SHA256SUMS", "SHA256SUMS"]);
}

#[test]
fn w15_update_refuses_install_without_person() {
    let install = Installation::new();
    let server = Release::new(NEW).serve(Fault::None);
    // No actor at all: before the fix this installed the release.
    let output = install.run(server.port, &["--json"], &[]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(stderr.contains("update_person_only"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "ask the person to run `WEFTON_DATA_DIR={} wefton update --json --actor human:<name>`",
            install.data.display()
        )),
        "{stderr}"
    );
    install.old_program_stands();
}

/// A refusal never prints a command that is
/// refused. Refuse the install, take the refusal's printed
/// `wefton update ...` command, fill in a name, paste it exactly, and
/// the install works.
#[test]
fn w15_update_printed_command_installs() {
    let install = Installation::new();
    let server = Release::new(NEW).serve(Fault::None);
    let output = install.run(server.port, &["--json"], &[]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(stderr.contains("update_person_only"), "{stderr}");
    let printed = stderr
        .split('`')
        .find(|part| part.contains("wefton update "))
        .unwrap_or_else(|| panic!("the refusal prints the person's command: {stderr}"));
    assert!(!printed.contains('\n'), "{printed:?}");
    assert!(
        printed.starts_with("WEFTON_DATA_DIR="),
        "the pasted line pins the refused folder: {printed:?}"
    );
    let program =
        wefton_foundation::next_command::quote_posix(&install.program.to_string_lossy(), true);
    let line = printed
        .replacen(" wefton ", &format!(" {program} "), 1)
        .replace("human:<name>", "human:tester");
    let updated = result(install.run_shell(server.port, &line, &[]));
    assert_eq!(updated["status"], "updated");
    assert_eq!(fs::read(&install.program).unwrap(), REPLACEMENT);
}

#[test]
fn w15_update_records_the_install_in_the_data_dir_audit_log() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;

    let install = Installation::new();
    // A machine with wefton state: materialize the store once.
    let state = wefton::web_fetch::open_state_ports(&install.data).unwrap();
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "update-project".into(),
                fields: [("name".into(), JsonValue::String("p".into()))].into(),
            },
        )
        .unwrap();
    drop(state);
    assert!(install.data.join("wefton.db").exists());
    let server = Release::new(NEW).serve(Fault::None);
    let updated = result(install.run(server.port, &["--json", "--actor", "human:tester"], &[]));
    assert_eq!(updated["status"], "updated");
    let audit = fs::read_to_string(install.data.join("audit.log")).unwrap();
    assert!(audit.contains("update.installed"), "{audit}");
    assert!(audit.contains("human:tester"), "{audit}");
    assert!(audit.contains(NEW), "{audit}");
}

/// A completed install whose audit append fails is
/// completed by a later run: the marker the install left behind is
/// repaired on already-newest, so the trace is never lost forever.
#[test]
fn real_iso_personask_r3_update_repairs_lost_install_record() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;

    const PERSON: [(&str, &str); 1] = [("WEFTON_ACTOR", "human:tester")];
    let install = Installation::new();
    let state = wefton::web_fetch::open_state_ports(&install.data).unwrap();
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "update-project".into(),
                fields: [("name".into(), JsonValue::String("p".into()))].into(),
            },
        )
        .unwrap();
    drop(state);
    // The audit cannot be appended: a folder stands where its file goes.
    let _ = std::fs::remove_file(install.data.join("audit.log"));
    std::fs::create_dir(install.data.join("audit.log")).unwrap();
    let server = Release::new(NEW).serve(Fault::None);
    let output = install.run(server.port, &["--json"], &PERSON);
    refused(output, "update_audit_failed");
    assert_eq!(fs::read(&install.program).unwrap(), REPLACEMENT);
    assert!(
        install.data.join("update.pending.json").exists(),
        "the failed record leaves its marker"
    );
    // The machine is fixed (the original program and record are back)
    // and serves the installed version again.
    std::fs::remove_dir(install.data.join("audit.log")).unwrap();
    fs::copy(PROGRAM, &install.program).unwrap();
    fs::write(
        &install.record,
        format!("{}  {}\n", original_digest(), install.program.display()),
    )
    .unwrap();
    let server = Release::new(CURRENT).serve(Fault::None);
    let output = install.run(server.port, &["--json"], &PERSON);
    assert_eq!(result(output)["status"], "already_newest");
    let audit = fs::read_to_string(install.data.join("audit.log")).unwrap();
    assert!(
        audit.contains("update.installed"),
        "the later run completes the install record: {audit}"
    );
    assert!(
        !install.data.join("update.pending.json").exists(),
        "the marker is cleared once its record lands"
    );
}

/// The update refusal's command keeps the data
/// folder. Update takes no `--data-dir` flag, so a folder chosen
/// through the environment is pinned with `WEFTON_DATA_DIR`: pasted
/// as printed the person approves the same folder.
#[test]
fn real_iso_personask_r3_update_refusal_keeps_data_dir() {
    let install = Installation::new();
    let server = Release::new(NEW).serve(Fault::None);
    let output = install.run(server.port, &["--json"], &[]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(stderr.contains("update_person_only"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "WEFTON_DATA_DIR={} wefton update",
            install.data.display()
        )),
        "the person's command keeps the data folder: {stderr}"
    );
}

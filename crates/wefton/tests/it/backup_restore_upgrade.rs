//! Write-minimum degradation through the binary: a store a newer wefton may write
//! stays readable here (`status` and `backup create` keep working) while writes
//! refuse. (The pre-upgrade copy the step leaves beside the store is named in
//! the refusal; no program puts it back in this release.)

use rusqlite::Connection;
use wefton_state_ports::store::{InsertRecord, StorePort};

#[cfg(target_os = "linux")]
#[test]
fn real_iso_updatewalk_open_wefton_mcp_survives_installer_replacement() {
    let root = tempfile::tempdir().unwrap();
    let installer = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh");
    let script = r#"
import hashlib, json, os, pathlib, select, shutil, sqlite3, subprocess, sys, tarfile, time
binary, installer, root = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
home = root / 'home'
home.mkdir()
data = home / '.local/share/wefton'
data.mkdir(parents=True)
prefix = home / '.local'
(prefix / 'bin').mkdir()
installed = prefix / 'bin/wefton'
shutil.copyfile(binary, installed)
installed.chmod(0o755)
stage = root / 'B/bin'
stage.mkdir(parents=True)
(stage / 'wefton').write_text('#!/bin/sh\necho B\n')
(stage / 'wefton').chmod(0o755)
archive = root / 'B.tar.gz'
with tarfile.open(archive, 'w:gz') as tar:
    tar.add(root / 'B', arcname='B')
with archive.open('rb') as source:
    payload = source.read(1048577)
assert len(payload) <= 1048576
(root / 'B.sums').write_text(hashlib.sha256(payload).hexdigest() + '  B.tar.gz\n')
env = {'HOME':str(home), 'PATH':'/usr/bin:/bin', 'WEFTON_RUNNER_AUTO_START':'0', 'LANG':'C'}
subprocess.run([str(installed), 'settings', 'set', 'search.meaning', 'off', '--actor', 'human:tester', '--data-dir', str(data)], env=env, check=True, stdout=subprocess.DEVNULL, timeout=30)
settings = data / 'config/embed.json'
def read_settings():
    with settings.open('rb') as file:
        contents = file.read(1048577)
    assert len(contents) <= 1048576
    return contents
before = read_settings()
# A seated leader for the format-upgrade probe below: the MCP call that
# must reach the format check runs as the controlling leader, because a
# `human:<name>` claim over MCP is refused at the person gate first.
bindir = root / 'bin'
bindir.mkdir()
for name in ['podman', 'bwrap']:
    (bindir / name).write_text('#!/bin/sh\\nexit 0\\n')
    (bindir / name).chmod(0o755)
host = dict(env, PATH=f"{bindir}:/usr/bin:/bin")
repo = root / 'repo'
repo.mkdir()
git = lambda *a: subprocess.run(['git', '-c', 'user.name=T', '-c', 'user.email=t@example.com', *a], cwd=repo, check=True, stdout=subprocess.DEVNULL, timeout=30)
git('init', '-q')
(repo / 'one.txt').write_text('one')
git('add', 'one.txt')
git('commit', '-qm', 'one')
testbin = os.environ['WEFTON_TEST_BIN']
init_env = dict(host, WEFTON_TEST_SANDBOX_DATA=str(data), WEFTON_TEST_SANDBOX_ACTOR='human:tester')
subprocess.run([testbin, '--exact', 'n01_project_open_cli::sandbox_test_support::run', '--nocapture'], env=init_env, cwd=repo, check=True, stdout=subprocess.DEVNULL, timeout=60)
roots = data / 'sandbox/approved-roots.json'
roots.write_text(json.dumps({'write': [str(root)]}))
roots.chmod(0o600)
opened = subprocess.run([str(installed), 'project', 'open', '--repo', str(repo), '--actor', 'human:tester', '--data-dir', str(data)], cwd=repo, env=host, check=True, stdout=subprocess.PIPE, text=True, timeout=60)
pid = json.loads(opened.stdout)['id']
subprocess.run([str(installed), 'agent', 'spawn', '--name', 'lead1', '--role', 'leader', '--seat', '--project', pid, '--actor', 'human:tester', '--data-dir', str(data)], env=host, check=True, stdout=subprocess.DEVNULL, timeout=60)
acquired = subprocess.run([str(installed), 'leader', 'acquire', '--agent', 'lead1', '--project', pid, '--actor', 'human:tester', '--data-dir', str(data), '--ttl', '3600', '--json'], env=host, check=True, stdout=subprocess.PIPE, text=True, timeout=60)
leader = json.loads(acquired.stdout)['leaderId']
child = subprocess.Popen([str(installed), 'mcp', '--mcp-surface', 'legacy', '--data-dir', str(data)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env)
try:
    pending = bytearray()
    def request(value):
        child.stdin.write(json.dumps(value) + '\n')
        child.stdin.flush()
        deadline = time.monotonic() + 30
        while b'\n' not in pending:
            left = deadline - time.monotonic()
            assert left > 0 and select.select([child.stdout], [], [], left)[0], 'MCP reply timed out'
            chunk = os.read(child.stdout.fileno(), min(65536, 1048577 - len(pending)))
            assert chunk, 'MCP closed without a reply'
            pending.extend(chunk)
            assert len(pending) <= 1048576, 'MCP reply exceeded limit'
        line, _, rest = pending.partition(b'\n')
        pending[:] = rest
        return json.loads(line)
    first = request({'jsonrpc':'2.0', 'id':1, 'method':'initialize', 'params':{'protocolVersion':'2024-11-05'}})
    assert first['id'] == 1 and first['result']['serverInfo']['name'] == 'wefton'
    subprocess.run(['sh', installer, '--archive', str(archive), '--sums', str(root / 'B.sums')], env=env, check=True, stdout=subprocess.DEVNULL, timeout=120)
    assert subprocess.check_output([str(installed)], text=True, timeout=15).strip() == 'B'
    second = request({'jsonrpc':'2.0', 'id':2, 'method':'tools/call', 'params':{'name':'version', 'arguments':{'args':['--json']}}})
    assert second['id'] == 2 and not second['result']['isError'], second
    with sqlite3.connect(data / 'wefton.db', timeout=10) as db:
        db.execute("UPDATE store_meta SET value='2' WHERE key='format_write_min'")
        db.execute("UPDATE store_meta SET value='9.9' WHERE key='last_written_by'")
    third = request({'jsonrpc':'2.0', 'id':3, 'method':'tools/call', 'params':{'name':'settings', 'arguments':{'args':['set','search.meaning','on','--actor',f'agent:{leader}']}}})
    assert third['result']['isError'] and 'update wefton' in json.dumps(third), third
    assert read_settings() == before, 'old process changed settings after format upgrade'
    child.stdin.close()
    child.stdin = None
    child.wait(timeout=30)
    assert child.returncode == 0, child.returncode
finally:
    if child.poll() is None and child.pid > 1:
        child.kill()
        child.wait(timeout=15)
"#;
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(env!("CARGO_BIN_EXE_wefton"))
        .arg(installer)
        .arg(root.path())
        // The seating below needs the real in-process sandbox init, so
        // the script drives it through this test binary.
        .env("WEFTON_TEST_BIN", std::env::current_exe().unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn updatewalk_older_settings_writer_refuses_newer_data() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(data.join("config")).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "keep".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let db = Connection::open(data.join("wefton.db")).unwrap();
    db.execute(
        "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE store_meta SET value = '9.9' WHERE key = 'last_written_by'",
        [],
    )
    .unwrap();
    drop(db);
    let config = data.join("config/embed.json");
    let original = br#"{"meaning":false,"other":"keep"}"#;
    std::fs::write(&config, original).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "settings",
            "set",
            "search.meaning",
            "on",
            "--actor",
            "human:tester",
            "--data-dir",
        ])
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "an older program changed a newer data folder: {output:?}"
    );
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("update wefton") && message.contains("9.9"),
        "{message}"
    );
    assert_eq!(std::fs::read(&config).unwrap(), original);
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_updatewalk_setup_command_refuses_newer_write_format() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "keep".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let db = Connection::open(data.join("wefton.db")).unwrap();
    db.execute(
        "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE store_meta SET value = '9.9' WHERE key = 'last_written_by'",
        [],
    )
    .unwrap();
    drop(db);
    let output = crate::harness::ext::wefton_command()
        .current_dir(root.path())
        .args(["setup", "--defaults", "--confirm", "--data-dir"])
        .arg(&data)
        .output()
        .unwrap();
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && message.contains("update wefton") && message.contains("9.9"),
        "{output:?}"
    );
    assert!(!data.join("context.json").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn updatewalk_settings_refuses_unsafe_or_unreadable_existing_files() {
    use std::os::unix::fs::symlink;
    for kind in ["link", "empty", "oversize"] {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir_all(data.join("config")).unwrap();
        let file = data.join("config/embed.json");
        let outside = root.path().join("outside");
        let original = match kind {
            "link" => {
                std::fs::write(&outside, b"do not change").unwrap();
                symlink(&outside, &file).unwrap();
                b"do not change".to_vec()
            }
            "empty" => {
                std::fs::write(&file, b"").unwrap();
                Vec::new()
            }
            _ => {
                let bytes = vec![b'x'; 1024 * 1024 + 1];
                std::fs::write(&file, &bytes).unwrap();
                bytes
            }
        };
        let output = crate::harness::ext::wefton_command()
            .args([
                "settings",
                "set",
                "search.meaning",
                "on",
                "--actor",
                "human:tester",
                "--data-dir",
            ])
            .arg(&data)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{kind}: {output:?}");
        assert_eq!(
            std::fs::read(if kind == "link" { &outside } else { &file }).unwrap(),
            original
        );
    }
}

#[test]
fn updatewalk_newer_read_format_is_refused_without_losing_records() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "keep".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let db = Connection::open(data.join("wefton.db")).unwrap();
    db.execute(
        "UPDATE store_meta SET value='2' WHERE key='format_read_min'",
        [],
    )
    .unwrap();
    drop(db);
    let output = crate::harness::ext::wefton_command()
        .args(["status", "--json", "--data-dir"])
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "a newer store must be refused: {output:?}"
    );
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("newer wefton") && message.contains("update wefton"),
        "{message}"
    );
    let db = Connection::open(data.join("wefton.db")).unwrap();
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM records WHERE collection='usage-blocked' AND id='keep'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 1,
        "refusing the store must preserve existing records"
    );
}

#[test]
fn write_minimum_store_stays_readable_status_and_backup_work() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "t1".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    // A newer wefton raised the write minimum: this one may read but not write.
    let db = Connection::open(data.join("wefton.db")).unwrap();
    db.execute(
        "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE store_meta SET value = '9.9' WHERE key = 'last_written_by'",
        [],
    )
    .unwrap();
    drop(db);
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let status = crate::harness::ext::wefton_command()
        .args(["status", "--data-dir"])
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let key = root.path().join("backup.key");
    std::fs::write(&key, [7u8; 32]).unwrap();
    let backup = root.path().join("backup");
    std::fs::create_dir(&backup).unwrap();
    let created = crate::harness::ext::run_wefton(
        &data,
        &[
            "backup",
            "create",
            "--output",
            backup.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
}
#[cfg(target_os = "linux")]
#[test]
fn printed_commands_restore_snapshot_from_settings_refusal() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data with spaces");
    std::fs::create_dir(&data).unwrap();
    crate::runner_autostart::seed_project(&data);
    fn open_project_store(dir: std::path::PathBuf) -> Box<dyn StorePort> {
        Box::new(wefton_storage::st_store::open_file_store(
            wefton_storage::st_store::FileStoreOptions {
                dir,
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            },
        ))
    }
    let _guard = wefton_testkit::RunnerStopGuard::new(
        env!("CARGO_BIN_EXE_wefton"),
        data.clone(),
        crate::runner_autostart::PROJECT,
        "human:test",
        open_project_store,
    );
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "snapshot-row".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let db = data.join("wefton.db");
    let snapshot = data.join("wefton.db.pre-upgrade-1-to-2-100-1.sqlite");
    std::fs::copy(&db, &snapshot).unwrap();
    let start = crate::harness::ext::wefton_command()
        .args([
            "runner",
            "start",
            "--project",
            crate::runner_autostart::PROJECT,
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        start.status.success(),
        "{}",
        String::from_utf8_lossy(&start.stderr)
    );
    let started = std::time::Instant::now();
    while !crate::runner_autostart::runner_running(&data)
        && started.elapsed() < std::time::Duration::from_secs(15)
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(crate::runner_autostart::runner_running(&data));
    let conn = Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
        [],
    )
    .unwrap();
    drop(conn);
    let output = crate::harness::ext::wefton_command()
        .args([
            "settings",
            "set",
            "review.diversity",
            "prefer",
            "--actor",
            "human:test",
            "--project",
            crate::runner_autostart::PROJECT,
            "--data-dir",
        ])
        .arg(&data)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let commands: Vec<_> = text
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|c| c.starts_with("mkdir ") || c.starts_with("mv ") || c.starts_with("cp "))
        .collect();
    assert_eq!(commands.len(), 5, "{text}");
    let execute_wefton = |prefix: &str| {
        let line = text
            .split('`')
            .skip(1)
            .step_by(2)
            .find(|line| line.starts_with(prefix))
            .unwrap();
        let line = line
            .replace("<id>", crate::runner_autostart::PROJECT)
            .replacen(
                "wefton ",
                &format!("'{}' ", env!("CARGO_BIN_EXE_wefton").replace('\'', "'\\''")),
                1,
            );
        let result = std::process::Command::new("sh")
            .arg("-c")
            .arg(&line)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{line}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    execute_wefton("wefton runner stop ");
    assert!(!crate::runner_autostart::runner_running(&data));
    std::fs::write(data.join("wefton.db-wal"), b"damaged wal").unwrap();
    std::fs::write(data.join("wefton.db-shm"), b"damaged shm").unwrap();
    for cmd in commands {
        assert!(
            std::process::Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .status()
                .unwrap()
                .success(),
            "{cmd}"
        );
    }
    assert_eq!(
        std::fs::read(data.join("wefton-recovery/wefton.db-wal")).unwrap(),
        b"damaged wal"
    );
    assert_eq!(
        std::fs::read(data.join("wefton-recovery/wefton.db-shm")).unwrap(),
        b"damaged shm"
    );
    assert!(data.join("wefton-recovery/wefton.db").is_file());
    execute_wefton("wefton runner start ");
    execute_wefton("wefton status ");
    let restored =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data,
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    assert!(
        restored
            .get("usage-blocked", "snapshot-row")
            .unwrap()
            .is_some()
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn updatewalk_linked_config_is_read_and_written_or_explained() {
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as symlink;
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let target = root.path().join("owned-config");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::write(
        target.join("embed.json"),
        br#"{"meaning":true,"other":"keep"}"#,
    )
    .unwrap();
    if let Err(error) = symlink(&target, data.join("config")) {
        #[cfg(windows)]
        if error.raw_os_error() == Some(1314) {
            eprintln!("directory symlinks are unavailable to this account: {error}");
            return;
        }
        panic!("cannot create config link: {error}");
    }
    let run = |args: &[&str]| {
        crate::harness::ext::wefton_command()
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .output()
            .unwrap()
    };
    let read = run(&["settings", "show"]);
    assert!(
        read.status.success(),
        "{}",
        String::from_utf8_lossy(&read.stderr)
    );
    assert!(String::from_utf8_lossy(&read.stdout).contains("search.meaning = on"));
    let write = run(&[
        "settings",
        "set",
        "search.meaning",
        "off",
        "--actor",
        "human:tester",
    ]);
    assert!(
        write.status.success(),
        "{}",
        String::from_utf8_lossy(&write.stderr)
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(target.join("embed.json")).unwrap()).unwrap();
    assert_eq!(saved["meaning"], false);
    assert_eq!(saved["other"], "keep");
    #[cfg(target_os = "linux")]
    std::fs::remove_file(data.join("config")).unwrap();
    #[cfg(windows)]
    std::fs::remove_dir(data.join("config")).unwrap();
    symlink(root.path().join("missing"), data.join("config")).unwrap();
    for args in [
        &["settings", "show"][..],
        &[
            "settings",
            "set",
            "search.meaning",
            "on",
            "--actor",
            "human:tester",
        ][..],
    ] {
        let result = run(args);
        assert!(!result.status.success(), "{args:?}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("config") && error.contains("設定"),
            "{error}"
        );
    }
    assert_eq!(
        std::fs::read(target.join("embed.json")).unwrap(),
        serde_json::to_vec_pretty(&saved).unwrap()
    );
}

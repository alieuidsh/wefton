//! ACCEPTANCE:
use super::super::real_iso_runtime_list_ship_01_acceptance::fixture_envelope;
use super::*;
use serde_json::Value;
use std::fs;
#[cfg(target_os = "linux")]
use wefton_contracts::runtime_list::document::DownloadLocation;
use wefton_contracts::runtime_list::document::ListDocument;

const ID: &str = "openai.codex";
const OLD: &str = "0.163.0";
const NEW: &str = if cfg!(windows) { "0.181.0" } else { "0.182.0" };

fn document() -> ListDocument {
    let mut doc = crate::harness::time_fmt::list_for_signing();
    doc.sequence = 42;
    let rows = &mut doc.clis[0].versions;
    for (os, version) in [
        ("windows", "0.181.0"),
        ("linux", "0.182.0"),
        ("linux", "0.170.0"),
    ] {
        let mut row = rows[0].clone();
        row.version = version.into();
        row.platforms.retain(|p| p.os == os);
        let p = &mut row.platforms[0];
        p.npm_platform_version = Some(
            p.npm_platform_version
                .as_ref()
                .unwrap()
                .replace(OLD, version),
        );
        p.archive_sri = None;
        p.executable.sha256 = sha256_hex(version.as_bytes());
        for h in &mut p.helpers {
            h.sha256 = sha256_hex(h.name.as_bytes());
        }
        rows.push(row);
    }
    doc
}

fn command(root: &Path, data: &Path, args: &[&str]) -> Command {
    let mut cmd = crate::harness::ext::wefton_command_from(wefton_binary());
    cmd.args(args)
        .arg("--json")
        .arg("--data-dir")
        .arg(data)
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("home"))
        .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", root.join("source").display()),
        );
    cmd
}

fn invoke(root: &Path, data: &Path, args: &[&str]) -> Vec<Value> {
    let mut cmd = command(root, data, args);
    let out =
        super::super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(60)).unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::Deserializer::from_str(&stdout)
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn trusted_release_comparison() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("home")).unwrap();
    let doc = document();
    let bytes = fixture_envelope(&doc, false);
    for name in ["F", "D", "N"] {
        let data = root.join(name);
        let state = open_state(&data);
        mark_ready_stub(&state, ID, if name == "N" { NEW } else { OLD });
        mark_ready_stub(&state, "github.copilot", "1.2.0");
        mark_ready_stub(&state, "api.synthetic", "1.0.0");
        if name != "F" {
            fs::write(data.join("runtimes/runtime-list.json"), &bytes).unwrap();
            fs::write(data.join("runtimes/runtime-list.seq"), "42").unwrap();
            let status = invoke(root, &data, &["status"]);
            assert_eq!(status[0]["runtime_list"]["sequence"], 42);
        }
        let before = snapshot_tree(&data);
        let rows = invoke(root, &data, &["setup", "fetch", "--check"]);
        assert_eq!(snapshot_tree(&data), before);
        assert_eq!(rows.len(), 2);
        let row = &rows[1];
        eprintln!(
            "{name} floor={OLD} list={} row={row}",
            if name == "F" { "none" } else { NEW }
        );
        assert_eq!(row["reviewed"], "0.180.0");
        assert_eq!(row["admitted"], if name == "N" { NEW } else { OLD });
        assert_eq!(
            row["platform"],
            format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
        );
        assert_eq!(row["target"], if name == "F" { "0.180.0" } else { NEW });
        assert_eq!(row["sequence"], if name == "F" { 0 } else { 42 });
        assert_eq!(
            row["freshness"],
            if name == "F" { "limited" } else { "valid" }
        );
        assert_eq!(row["upstream"]["status"], "not_checked");
        assert!(
            row["message"]
                .as_str()
                .unwrap()
                .contains("named path unchanged"),
            "{row}"
        );
        if name == "D" {
            // A local-binary handoff needs the user's files, so no command
            // is printed: the message says in words what to supply.
            assert!(row["command"].is_null());
            for key in ["message", "message_zh_tw"] {
                if let Some(text) = row[key].as_str() {
                    assert!(text.contains("--runtime-binary"), "{key}: {text}");
                    for banned in [
                        "$BIN",
                        "$LIST",
                        "$D",
                        "/path/to",
                        "<path>",
                        "wefton setup --",
                    ] {
                        assert!(
                            !text.contains(banned),
                            "{key} must not print a command: {text}"
                        );
                    }
                }
            }
        } else {
            assert!(row["command"].is_null());
        }
        assert_eq!(
            row["status"],
            if name == "N" {
                "current"
            } else {
                "update_available"
            }
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn fresh_list_in_same_maintenance_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("home")).unwrap();
    let data = root.join("D");
    let state = open_state(&data);
    mark_ready_stub(&state, ID, OLD);
    mark_ready_stub(&state, "github.copilot", "1.2.0");
    mark_ready_stub(&state, "api.synthetic", "1.0.0");
    fs::create_dir_all(data.join("locks")).unwrap();
    fs::write(data.join("sandbox.json"),r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","network":"none"}"#).unwrap();
    let registry = data.join("runtimes/registry.json");
    let mut body: Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    body["runtimes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"id":"meta.muse","state":"INSTALLED","plugin_version":"0.1.0"}));
    fs::write(&registry, body.to_string()).unwrap();
    let original = fs::read(&registry).unwrap();
    let mut doc = document();
    fs::write(root.join("source"), fixture_envelope(&doc, false)).unwrap();
    let mut args = vec![
        "maintenance",
        "--actor",
        "human:probe",
        "--only",
        "runtime-updates",
    ];
    let live = invoke(root, &data, &args);
    eprintln!("fresh {}", live[0]);
    assert_eq!(live[0]["updatesAvailable"], 1);
    assert_eq!(live[0]["rows"].as_array().unwrap().len(), 2);
    let row = &live[0]["rows"][1];
    assert_eq!(row["source"], "fetched");
    assert_eq!(row["target"], NEW);
    assert_eq!(fs::read(&registry).unwrap(), original);
    let status = invoke(root, &data, &["status"]);
    assert_eq!(status[0]["runtime_list"]["sequence"], 42);
    let before = snapshot_tree(&data);
    args.push("--dry-run");
    let dry = invoke(root, &data, &args);
    assert_eq!(snapshot_tree(&data), before);
    let check = invoke(root, &data, &["setup", "fetch", "--check", "--runtime", ID]);
    assert_eq!(snapshot_tree(&data), before);
    assert_eq!(dry[0]["updatesAvailable"], 1);
    assert_eq!(dry[0]["rows"][1], check[0]);
    for k in [
        "runtime_id",
        "admitted",
        "reviewed",
        "status",
        "sequence",
        "platform",
        "target",
        "command",
        "freshness",
    ] {
        assert_eq!(check[0][k], row[k], "{k}");
    }
    assert_eq!(check[0]["source"], "cached");
    args.pop();
    doc.sequence = 41;
    fs::write(root.join("source"), fixture_envelope(&doc, false)).unwrap();
    let replay = invoke(root, &data, &args);
    assert_eq!(replay[0]["rows"][1]["sequence"], 42);
    assert_eq!(replay[0]["rows"][1]["notice"], "runtime_list_replayed");
}

/// A self-contained codex fixture binary: the sandbox binds only the
/// binary itself, so the schema dump the contract requires is embedded as
/// heredocs. `--version` prints the version line; the dump branch replays
/// the pinned schema files into the sandbox output directory.
#[cfg(target_os = "linux")]
fn dump_script(version: &str) -> Vec<u8> {
    let mut out = String::from(
        "#!/bin/sh\nif [ \"$1\" = \"app-server\" ]; then\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\nif [ \"$prev\" = \"--out\" ]; then out=\"$arg\"; fi\nprev=\"$arg\"\ndone\n",
    );
    for (file, text) in [
        schema_fixture!("0.171.0", "v1/InitializeParams.json"),
        schema_fixture!("0.171.0", "v1/InitializeResponse.json"),
        schema_fixture!("0.171.0", "v2/ThreadStartParams.json"),
        schema_fixture!("0.171.0", "v2/ThreadStartResponse.json"),
        schema_fixture!("0.171.0", "v2/ThreadResumeParams.json"),
        schema_fixture!("0.171.0", "v2/ThreadResumeResponse.json"),
        schema_fixture!("0.171.0", "v2/TurnStartParams.json"),
        schema_fixture!("0.171.0", "v2/TurnStartResponse.json"),
        schema_fixture!("0.171.0", "v2/TurnInterruptParams.json"),
        schema_fixture!("0.171.0", "v2/TurnStartedNotification.json"),
        schema_fixture!("0.171.0", "v2/TurnCompletedNotification.json"),
        schema_fixture!("0.171.0", "v2/ItemCompletedNotification.json"),
        schema_fixture!("0.171.0", "v2/AgentMessageDeltaNotification.json"),
    ] {
        let dir = file.split('/').next().unwrap_or("");
        out.push_str(&format!("mkdir -p \"$out/{dir}\"\n"));
        out.push_str(&format!(
            "cat > \"$out/{file}\" <<'WEFTON_SCHEMA_EOF_9Z'\n{text}\nWEFTON_SCHEMA_EOF_9Z\n"
        ));
    }
    out.push_str(&format!("exit 0\nfi\necho \"codex-cli {version}\"\n"));
    out.into_bytes()
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_newer_signed_row_without_conforming_download_installs_table_with_note() {
    // Rewrites the old stale-download refusal: a signed list newer
    // than the table no longer refuses before transfer. The newer row
    // carries a shaped-but-unusable download the compiled vendor-host pin
    // refuses, so the walk skips it exactly as it skips any non-conforming
    // row, installs the table version the list still carries, and names the
    // newer version with one sentence why. Red on older code:
    // exit 1 with reviewed_download_unavailable and no transfer.
    // The installed copy below it is read-only.
    let tmp = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let root = tmp.path();
    fs::create_dir(root.join("home")).unwrap();
    let data = root.join("D");
    let state = open_state(&data);
    mark_ready_stub(&state, ID, OLD);
    // The npm layout survives in the fixture rows: vendor root, helper
    // files and version file, with fixture hashes. Helpers are read for
    // admission, never run.
    let triple = format!(
        "vendor/{}-unknown-{}-musl",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    let helpers: Vec<(&str, Vec<u8>)> = [
        "bin/codex-code-mode-host",
        "codex-resources/bwrap",
        "codex-path/rg",
    ]
    .into_iter()
    .map(|relpath| {
        (
            relpath,
            format!("#!/bin/sh\nexit 0 # {relpath}\n").into_bytes(),
        )
    })
    .collect();
    let script = dump_script("0.170.0");
    // The newer row names its own release bytes: two versions never share
    // an executable hash, or the hash lookup cannot tell them apart.
    let newer_script = dump_script("0.182.0");
    let mut entries = vec![
        (format!("{triple}/bin/codex"), script.clone()),
        (
            "codex-package.json".to_owned(),
            b"{\"name\":\"@openai/codex\",\"version\":\"0.170.0\"}\n".to_vec(),
        ),
    ];
    entries.extend(
        helpers
            .iter()
            .map(|(relpath, bytes)| (format!("{triple}/{relpath}"), bytes.clone())),
    );
    let entry_refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let tgz = tarball(&entry_refs);
    let server = super::FileServer::start(tgz.clone());
    let mut doc = document();
    for row in doc.clis[0]
        .versions
        .iter_mut()
        .filter(|row| row.version == "0.170.0" || row.version == "0.182.0")
    {
        for platform in row.platforms.iter_mut().filter(|p| p.os == "linux") {
            // The reviewed npm layout survives; only the hashes are
            // fixtures. A newer row without a conforming download still
            // parses, then the compiled vendor-host pin refuses it, so the
            // walk skips it exactly as it skips any non-conforming row.
            // A loopback address would not parse and would invalidate the
            // whole list.
            platform.npm_platform_version = Some(format!("{}-linux-x64", row.version));
            for (helper, (_, bytes)) in platform.helpers.iter_mut().zip(helpers.iter()) {
                helper.sha256 = sha256_hex(bytes);
            }
            platform.executable.sha256 = sha256_hex(&script);
            if row.version == "0.182.0" {
                platform.executable.sha256 = sha256_hex(&newer_script);
                platform.download = Some(DownloadLocation {
                    url: "https://example.invalid/newer.tgz".into(),
                    size: 11,
                });
                platform.archive_sri = Some(sri(b"newer-bytes"));
            }
        }
    }
    // The refresh fetches the list from the source: hand it the envelope
    // the same way, and keep the direct write of the previous cached-list
    // path.
    fs::write(root.join("source"), fixture_envelope(&doc, false)).unwrap();
    fs::write(
        data.join("runtimes/runtime-list.json"),
        fixture_envelope(&doc, false),
    )
    .unwrap();
    let table = root.join("table.json");
    fs::write(
        &table,
        Value::Array(vec![table_row_json(
            ID,
            "0.170.0",
            &server.url,
            &sri(&tgz),
            &format!("{triple}/bin/codex"),
        )])
        .to_string(),
    )
    .unwrap();
    let fetch = || {
        let mut cmd = command(
            root,
            &data,
            &["setup", "fetch", "--runtime", ID, "--actor", "human:probe"],
        );
        cmd.env("WEFTON_TEST_FETCH_TABLE", &table);
        let out =
            super::super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(60))
                .unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
    };
    let result = fetch();
    eprintln!("fetch {result}");
    assert_eq!(result["version"], "0.170.0");
    assert_eq!(result["admitted"], true);
    assert_eq!(result["admission"], "signed");
    assert!(
        result["note"].as_str().unwrap().contains("0.182.0"),
        "the answer names the newer version: {result}"
    );
    let placed = data.join("runtimes/fetched").join(ID).join(format!(
        "0.170.0-{os}-{arch}",
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH
    ));
    assert!(placed.is_dir(), "table version placed: {result}");
    // A second fetch is a no-op: the signed row admits the placed copy.
    let again = fetch();
    assert_eq!(again["already_present"], true, "{again}");
    assert_eq!(again["bytes"], 0, "{again}");
}

#[cfg(target_os = "linux")]
#[test]
fn stale_download_without_fallback_is_refused_before_transfer() {
    // The join keeps the quad refusal for the true gap (renamed from
    // stale_download_is_refused_before_transfer): the eligible version
    // has no reviewed download and the signed list supersedes the table
    // build (replaces), so the walk has no fallback. The fetch refuses
    // before any transfer and names the local way in. The fallback side
    // is covered by real_iso_newer_signed_row_without_conforming_download_installs_table_with_note above.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("home")).unwrap();
    let data = root.join("D");
    let state = open_state(&data);
    mark_ready_stub(&state, ID, OLD);
    let mut doc = document();
    // A valid replaces chain on the table version: the head names the
    // old row's hash, carries no download, and supersedes the table
    // build, so the walk is truly empty.
    for row in doc.clis[0]
        .versions
        .iter_mut()
        .filter(|row| row.version == NEW)
    {
        for platform in row.platforms.iter_mut().filter(|p| p.os == "linux") {
            platform.executable.sha256 = sha256_hex(b"newer-bytes");
            platform.download = Some(DownloadLocation {
                url: "https://example.invalid/newer.tgz".into(),
                size: 11,
            });
            platform.archive_sri = Some(sri(b"newer-bytes"));
        }
    }
    for row in doc.clis[0]
        .versions
        .iter_mut()
        .filter(|row| row.version == OLD)
    {
        let old = row
            .platforms
            .iter()
            .find(|p| p.os == "linux" && p.arch == std::env::consts::ARCH)
            .expect("floor linux row")
            .clone();
        let mut head = old.clone();
        head.executable.sha256 = sha256_hex(b"replaces-head-bytes");
        head.archive_sri = None;
        head.download = None;
        head.replaces = Some(old.executable.sha256.clone());
        row.platforms.push(head);
    }
    fs::write(root.join("source"), fixture_envelope(&doc, false)).unwrap();
    fs::write(
        data.join("runtimes/runtime-list.json"),
        fixture_envelope(&doc, false),
    )
    .unwrap();
    let registry = data.join("runtimes/registry.json");
    let before = fs::read(&registry).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut artifact = dummy_table_row(ID, OLD);
    artifact["artifacts"][0]["url"] =
        format!("http://{}/old.tgz", listener.local_addr().unwrap()).into();
    let table = root.join("table.json");
    fs::write(&table, Value::Array(vec![artifact]).to_string()).unwrap();
    let mut cmd = command(
        root,
        &data,
        &["setup", "fetch", "--runtime", ID, "--actor", "human:probe"],
    );
    cmd.env("WEFTON_TEST_FETCH_TABLE", table);
    let out =
        super::super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(60)).unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    eprintln!("fetch {result}");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(result["reason"], "reviewed_download_unavailable");
    assert_eq!(result["target"], NEW);
    // A command with $BIN, $LIST or $D cannot be pasted into an
    // empty shell. The installed CLI must discover the local program.
    let next = format!("wefton setup --runtime {ID} --data-dir {}", data.display());
    assert_eq!(result["next"], next);
    assert_eq!(result["manual_step"], next);
    assert_eq!(result["manual_step_zh_tw"], next);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read(&registry).unwrap(), before);
}

#[test]
fn invalid_or_expired_evidence_cannot_offer_an_update() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("home")).unwrap();
    let data = root.join("D");
    let state = open_state(&data);
    mark_ready_stub(&state, ID, OLD);
    let mut expired = document();
    expired.issued_at = "2026-11-01T00:00:00Z".into();
    expired.expires_at = "2026-11-30T00:00:00Z".into();
    for (bytes, seq, reason, notice) in [
        (
            b"malformed".to_vec(),
            42,
            "runtime_list_rejected",
            "runtime_list_unverifiable",
        ),
        (
            fixture_envelope(&document(), true),
            42,
            "runtime_list_rejected",
            "runtime_list_signature_invalid",
        ),
        (
            fixture_envelope(&document(), false),
            43,
            "runtime_list_rejected",
            "runtime_list_replayed",
        ),
        (
            fixture_envelope(&expired, false),
            42,
            "runtime_list_expired",
            "runtime_list_offline",
        ),
    ] {
        fs::write(data.join("runtimes/runtime-list.json"), bytes).unwrap();
        fs::write(data.join("runtimes/runtime-list.seq"), seq.to_string()).unwrap();
        let before = snapshot_tree(&data);
        let rows = invoke(root, &data, &["setup", "fetch", "--check", "--runtime", ID]);
        assert_eq!(rows[0]["status"], "unknown", "{rows:?}");
        assert_eq!(rows[0]["reason"], reason);
        assert_eq!(rows[0]["notice"], notice, "{rows:?}");
        assert!(rows[0]["command"].is_null());
        assert_eq!(snapshot_tree(&data), before);
    }
}

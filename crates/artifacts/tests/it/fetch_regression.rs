use base64::Engine as _;
use sha2::{Digest, Sha512};
use std::{fs, io::Write, path::PathBuf, time::Duration};
use wefton_artifacts::native_release::acquire::fetch::{
    FetchReason, FetchRequest, fetch_from_table,
};
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest, HttpTransferResult};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

struct Data(PathBuf);
impl Data {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fetch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }
    fn request(&self) -> FetchRequest<'_> {
        FetchRequest {
            runtime_id: "fixture",
            os: "linux",
            arch: "x86_64",
            data_dir: &self.0,
            deadline: Duration::from_secs(20),
            exclusion: None,
        }
    }
    fn staging(&self) -> PathBuf {
        self.0.join("runtimes/fetch-staging")
    }
}
impl Drop for Data {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Http<F>(F);
impl<F: Fn(&HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> + Send + Sync> HttpPort
    for Http<F>
{
    fn transfer_from_hosts(
        &self,
        r: &HttpTransferRequest,
        _: &[String],
        _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<HttpTransferResult, WeftonError> {
        (self.0)(r)
    }
    fn transfer(&self, _: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
        unreachable!()
    }
}
fn offline(_: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
    Err(WeftonError {
        code: ErrorCode::IoError,
        message: "offline".into(),
        details: Default::default(),
    })
}
fn serve(r: &HttpTransferRequest, bytes: &[u8]) -> Result<HttpTransferResult, WeftonError> {
    let path = r.staging_destination.join("file");
    fs::write(&path, bytes).unwrap();
    Ok(HttpTransferResult {
        source_ref: r.source_ref.clone(),
        staged_path: path,
        bytes_written: bytes.len() as u64,
        sha256: String::new(),
    })
}
fn row(bytes: &[u8], kind: &str, entry: &str) -> serde_json::Value {
    serde_json::json!({"runtime_id":"fixture","channel":"stable","version":"1.0.0","source_kind":kind,
        "artifacts":[{"os":"linux","arch":"x86_64","windows":false,"triple":"test","max_bytes":65536,
        "url":"https://example.test/run","sri":format!("sha512-{}",base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))),"entry":entry}]})
}
fn table(bytes: &[u8], kind: &str, entry: &str) -> String {
    serde_json::json!([row(bytes, kind, entry)]).to_string()
}
fn binary() -> String {
    table(b"cli", "https_binary", "cli")
}
fn archive(helper: &str) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for name in ["cli", helper] {
        let mut h = tar::Header::new_ustar();
        h.set_size(name.len() as u64);
        h.set_mode(0o755);
        b.append_data(&mut h, name, name.as_bytes()).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&b.into_inner().unwrap()).unwrap();
    gz.finish().unwrap()
}

#[test]
fn crartifacts_01_replacement_recovery() {
    let data = Data::new("recovery");
    let req = data.request();
    let old = fetch_from_table(
        &binary(),
        &req,
        &Http(|r: &HttpTransferRequest| serve(r, b"cli")),
    )
    .unwrap();
    fs::write(old.install_dir.join("marker"), b"prior").unwrap();
    let interrupted = data.staging().join("999999999-0/replaced");
    fs::create_dir_all(interrupted.parent().unwrap()).unwrap();
    fs::rename(&old.install_dir, &interrupted).unwrap();
    let update = table(b"update", "https_binary", "cli");
    let result = fetch_from_table(&update, &req, &Http(offline));
    assert!(
        old.install_dir.join("marker").is_file(),
        "lost old install after {result:?}"
    );
    assert_eq!(result.unwrap_err().reason, FetchReason::Offline);
    assert_eq!(fs::read(old.executable).unwrap(), b"cli");

    // A stale backup with no unique destination must survive a fetch for
    // another runtime, and cannot displace or obstruct a committed winner.
    fs::create_dir_all(&interrupted).unwrap();
    fs::write(interrupted.join("prior"), b"other").unwrap();
    fs::write(
        interrupted.join("fetch-receipt.json"),
        br#"{"runtime_id":"other","version":"1.0.0"}"#,
    )
    .unwrap();
    let fresh = fetch_from_table(
        &update,
        &req,
        &Http(|r: &HttpTransferRequest| serve(r, b"update")),
    )
    .unwrap();
    assert_eq!(fs::read(fresh.executable).unwrap(), b"update");
    fs::write(
        interrupted.join("fetch-receipt.json"),
        br#"{"runtime_id":"fixture","version":"1.0.0"}"#,
    )
    .unwrap();
    assert!(
        fetch_from_table(&update, &req, &Http(offline))
            .unwrap()
            .already_present
    );
    assert_eq!(fs::read(interrupted.join("prior")).unwrap(), b"other");
}

#[test]
fn crartifacts_02_live_attempt() {
    let data = Data::new("live");
    let req = data.request();
    let client = Http(|r: &HttpTransferRequest| {
        let marker = r.staging_destination.join("alive");
        fs::write(&marker, b"live").unwrap();
        let mut short = data.request();
        short.deadline = Duration::from_millis(2);

        let nested = Http(|q: &HttpTransferRequest| {
            assert_ne!(q.staging_destination, r.staging_destination);
            offline(q)
        });
        std::thread::sleep(Duration::from_millis(4));
        let _ = fetch_from_table(&binary(), &short, &nested);
        assert!(marker.exists());
        serve(r, b"cli")
    });
    let outcome = fetch_from_table(&binary(), &req, &client).unwrap();
    assert_eq!(fs::read(outcome.executable).unwrap(), b"cli");
}

#[test]
fn crartifacts_02_occupied_attempt() {
    let data = Data::new("occupied");
    let occupied = data.staging().join(format!("{}-0", std::process::id()));
    fs::create_dir_all(&occupied).unwrap();
    fs::write(occupied.join("marker"), b"prior").unwrap();
    fetch_from_table(
        &binary(),
        &data.request(),
        &Http(|r: &HttpTransferRequest| serve(r, b"cli")),
    )
    .unwrap();
    assert!(occupied.join("marker").is_file());
}

#[test]
fn crartifacts_03_rollback_ownership() {
    let data = Data::new("rollback");
    let sibling = data.staging().join("other");
    let nested = data.0.join("runtimes/side/empty");
    let client = Http(|r: &HttpTransferRequest| {
        fs::create_dir(&sibling).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.with_file_name("keep"), b"keep").unwrap();
        offline(r)
    });
    assert_eq!(
        fetch_from_table(&binary(), &data.request(), &client)
            .unwrap_err()
            .reason,
        FetchReason::Offline
    );
    assert!(sibling.is_dir() && nested.is_dir() && nested.with_file_name("keep").is_file());
}

#[test]
fn crartifacts_04_cache_identity() {
    let data = Data::new("cache");
    let bytes = archive("worker");
    let req = data.request();
    let get = |entry: &str| {
        fetch_from_table(
            &table(&bytes, "https_archive", entry),
            &req,
            &Http(|r: &HttpTransferRequest| serve(r, &bytes)),
        )
        .unwrap()
    };
    let cli = get("cli");
    let worker = cli.install_dir.join("worker");
    assert!(
        fetch_from_table(&table(&bytes, "https_archive", "cli"), &req, &Http(offline))
            .unwrap()
            .already_present
    );
    fs::remove_file(&worker).unwrap();
    assert!(!get("cli").already_present);
    fs::write(&worker, b"changed").unwrap();
    assert!(!get("cli").already_present);
    assert_eq!(fs::read(&worker).unwrap(), b"worker");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cli.executable, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!get("cli").already_present);
        assert_eq!(
            fs::metadata(cli.executable).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert_eq!(get("worker").executable, worker);
}

#[test]
fn crartifacts_05_whole_budget() {
    let data = Data::new("budget");
    let mut req = data.request();
    fetch_from_table(
        &binary(),
        &req,
        &Http(|r: &HttpTransferRequest| serve(r, b"cli")),
    )
    .unwrap();
    req.deadline = Duration::ZERO;
    assert_eq!(
        fetch_from_table(&binary(), &req, &Http(offline))
            .unwrap_err()
            .reason,
        FetchReason::DeadlineExpired
    );
}

#[test]
fn crartifacts_07_local_io() {
    let data = Data::new("blocked");
    fs::create_dir_all(data.0.join("runtimes")).unwrap();
    fs::write(data.staging(), b"blocked").unwrap();
    let error = fetch_from_table(
        &binary(),
        &data.request(),
        &Http(|_: &HttpTransferRequest| panic!("unexpected transfer")),
    )
    .unwrap_err();
    assert_eq!(error.reason.code(), "fetch_local_io");
    assert!(!error.reason.message_en().contains("verified"));
    assert!(!error.reason.message_zh_tw().contains("已驗證"));
}

#[test]
fn crartifacts_22_platform_rows() {
    use wefton_artifacts::native_release::acquire::check::check_admitted_updates;
    let linux = row(b"cli", "https_binary", "cli");
    let mut windows = row(b"exe", "https_binary", "cli.exe");
    windows["version"] = "2.0.0".into();
    windows["artifacts"][0]["os"] = "windows".into();
    windows["artifacts"][0]["windows"] = true.into();
    windows["artifacts"][0]["url"] = "https://example.test/win".into();
    for rows in [
        serde_json::json!([linux, windows]),
        serde_json::json!([windows, linux]),
    ] {
        let table = rows.to_string();
        for (os, version, entry, bytes, url) in [
            ("windows", "2.0.0", "cli.exe", b"exe", "win"),
            ("linux", "1.0.0", "cli", b"cli", "run"),
        ] {
            let data = Data::new("split");
            let mut req = data.request();
            req.os = os;
            let check =
                check_admitted_updates(&table, os, "x86_64", &[("fixture", "0.1.0")]).unwrap();
            assert_eq!(check[0].reviewed.as_deref(), Some(version));
            assert!(check[0].command.is_some());
            let out = fetch_from_table(
                &table,
                &req,
                &Http(|r: &HttpTransferRequest| {
                    assert_eq!(r.source_ref, format!("https://example.test/{url}"));
                    serve(r, bytes)
                }),
            )
            .unwrap();
            assert_eq!(out.version, version);
            assert!(out.executable.ends_with(entry));
            assert_eq!(fs::read(out.executable).unwrap(), bytes);
        }
    }
}

#[test]
fn crartifacts_24_plain_rollback() {
    let data = Data::new("plain");
    let sub = data.0.join("dist-package");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("keep"), b"keep").unwrap();
    let bytes = archive("dist-package/worker");
    let download = data.0.join("download");
    fs::write(&download, &bytes).unwrap();
    let extract = |entry: &str| {
        let mut platform = row(&bytes, "https_archive", entry);
        platform["artifacts"][0]["os"] = std::env::consts::OS.into();
        platform["artifacts"][0]["arch"] = std::env::consts::ARCH.into();
        let adapter = wefton_artifacts::native_release::table_adapter_from_text(
            &serde_json::json!([platform]).to_string(),
            "fixture",
        )
        .unwrap();
        adapter.extract(&data.0, std::slice::from_ref(&download))
    };
    assert!(extract("missing").is_err());
    assert!(!sub.join("worker").exists());
    assert_eq!(fs::read(sub.join("keep")).unwrap(), b"keep");
    assert_eq!(fs::read(&download).unwrap(), bytes);
    extract("cli").unwrap();
}
#[test]
fn crartifacts_08_receipt_collision() {
    for name in ["fetch-receipt.json", "FETCH-RECEIPT.JSON"] {
        for (bytes, kind, entry) in [
            (b"updated".to_vec(), "https_binary", name),
            (archive(name), "https_archive", "cli"),
        ] {
            let data = Data::new("reserved");
            let req = data.request();
            let old = fetch_from_table(
                &binary(),
                &req,
                &Http(|r: &HttpTransferRequest| serve(r, b"cli")),
            )
            .unwrap();
            let result = fetch_from_table(
                &table(&bytes, kind, entry),
                &req,
                &Http(|r: &HttpTransferRequest| serve(r, &bytes)),
            );
            assert!(result.is_err(), "{result:?}");
            assert_eq!(fs::read(old.executable).unwrap(), b"cli");
        }
    }
}

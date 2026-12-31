use super::*;
use wefton_execution_ports::http::*;
struct Http;
impl HttpPort for Http {
    fn transfer_from_hosts(
        &self,
        _: &HttpTransferRequest,
        _: &[String],
        _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<HttpTransferResult, WeftonError> {
        panic!("unexpected transfer")
    }
    fn transfer(&self, _: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
        panic!("unexpected transfer")
    }
}
fn request(id: &str) -> NativeStageRequest {
    NativeStageRequest {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "r".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "u".into(),
            data_dir_identity: "d".into(),
            project_id: None,
        },
        reason_code: "r".into(),
        runtime_id: id.into(),
        mode: "native".into(),
        channel: "stable".into(),
        selected_version: None,
        actor: "a".into(),
        operation_id: "o".into(),
    }
}
fn fixture() -> Value {
    serde_json::from_str(include_str!("../../data/reviewed_releases.json")).unwrap()
}
fn artverify_catalog_fixture()
-> Result<wefton_environment_rules::native_catalog::NativeCatalog, WeftonError> {
    let (os, arch) = super::super::host_platform();
    let catalog = serde_json::json!({
        "profiles": [],
        "postures": [],
        "native_sources": [{
            "runtime_id": "openai.codex",
            "adapter": "a",
            "sources": [{
                "version": "0.180.0",
                "os": os,
                "architecture": arch,
                "url": "https://example.test/a",
                "sha256": "a".repeat(64),
                "checksum_url": "https://example.test/sum",
                "format": "raw",
                "executable": "bin/run",
                "assets": [],
            }],
            "prerequisites": [],
        }],
    });
    wefton_environment_rules::native_catalog::NativeCatalog::from_json_text(&catalog.to_string())
}

#[test]
fn artverify_catalog_sha256_lookup() {
    let http = crate::http_transfer::HttpAdapter;
    let request = request("openai.codex");
    let mut adapter = TableAcquisitionAdapter::production().unwrap();
    adapter.catalog = artverify_catalog_fixture;
    let resolved = adapter.resolve(&request, &http).unwrap();
    assert_eq!(resolved.sha256, Some("a".repeat(64)));

    adapter.row.version = "9.9.9".into();
    let resolved = adapter.resolve(&request, &http).unwrap();
    assert_eq!(resolved.sha256, None);
}

#[test]
fn rt8_production_rows_exact() {
    let rows = parse(include_str!("../../data/reviewed_releases.json")).unwrap();
    let mut ids: Vec<&str> = rows.iter().map(|row| row.runtime_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        [
            "github.copilot",
            "google.agy",
            "meta.muse",
            "openai.codex",
            "pi.pi",
            "xai.grok",
        ]
    );
    let r = &rows[0];
    assert_eq!(
        (&*r.runtime_id, &*r.channel, &*r.version),
        ("openai.codex", "stable", "0.180.0")
    );
    let expected = [
        (
            "linux",
            "x86_64",
            "linux-x64",
            "J4NDVus5omTCK+onN+a8KFUcXmP2ddc3FB/FPikrGQfIU5eJyMZ/5gu5bvp49+9pbbvx2YwO6VDMqmT+arcyQg==",
            "x86_64-unknown-linux-musl",
            false,
            163577856,
        ),
        (
            "linux",
            "aarch64",
            "linux-arm64",
            "8biBqj5XLrjfB1PKB5/WlZjKUGhQ8koRBVi5CIRwg97ZXlcd039vizJ3gOfr/3z/0sUaI+9Rx8GVEtS+fsQ5sA==",
            "aarch64-unknown-linux-musl",
            false,
            268435456,
        ),
        (
            "windows",
            "x86_64",
            "win32-x64",
            "d2lvL89PG2IqUOoF66EeGOUP9swhXcXDrjcEUqf0oEwa6jUWbGGpi6pnZWugr4UsqsHNcPgMlA5JnHINRH6g0Q==",
            "x86_64-pc-windows-msvc",
            true,
            268435456,
        ),
        (
            "windows",
            "aarch64",
            "win32-arm64",
            "Xgm/yL/aXoyP3AGMPKCGf7n0MK6svAjEr9KZCjodbGnhESTLEpxgw13Qotc4swycbqmRVLOTMvArq/jrVOFbcw==",
            "aarch64-pc-windows-msvc",
            true,
            268435456,
        ),
    ];
    assert_eq!(r.artifacts.len(), 4);
    for (a, (os, arch, suffix, hash, triple, windows, max)) in r.artifacts.iter().zip(expected) {
        assert_eq!(
            (&*a.os, &*a.arch, &*a.triple, a.windows, a.max_bytes),
            (os, arch, triple, windows, max)
        );
        assert_eq!(
            a.url,
            format!("https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-{suffix}.tgz")
        );
        assert_eq!(a.sri, format!("sha512-{hash}"));
        assert_eq!(
            a.entry,
            format!(
                "vendor/{triple}/bin/{}",
                if windows { "codex.exe" } else { "codex" }
            )
        );
    }
}

const CODEX_ROW_REVIEWED: &str = r#"  {
    "runtime_id": "openai.codex",
    "channel": "stable",
    "version": "0.180.0",
    "source_kind": "npm_tarball",
    "artifacts": [
      {
        "os": "linux",
        "arch": "x86_64",
        "url": "https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-linux-x64.tgz",
        "sri": "sha512-J4NDVus5omTCK+onN+a8KFUcXmP2ddc3FB/FPikrGQfIU5eJyMZ/5gu5bvp49+9pbbvx2YwO6VDMqmT+arcyQg==",
        "triple": "x86_64-unknown-linux-musl",
        "windows": false,
        "max_bytes": 163577856,
        "entry": "vendor/x86_64-unknown-linux-musl/bin/codex"
      },
      {
        "os": "linux",
        "arch": "aarch64",
        "url": "https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-linux-arm64.tgz",
        "sri": "sha512-8biBqj5XLrjfB1PKB5/WlZjKUGhQ8koRBVi5CIRwg97ZXlcd039vizJ3gOfr/3z/0sUaI+9Rx8GVEtS+fsQ5sA==",
        "triple": "aarch64-unknown-linux-musl",
        "windows": false,
        "max_bytes": 268435456,
        "entry": "vendor/aarch64-unknown-linux-musl/bin/codex"
      },
      {
        "os": "windows",
        "arch": "x86_64",
        "url": "https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-win32-x64.tgz",
        "sri": "sha512-d2lvL89PG2IqUOoF66EeGOUP9swhXcXDrjcEUqf0oEwa6jUWbGGpi6pnZWugr4UsqsHNcPgMlA5JnHINRH6g0Q==",
        "triple": "x86_64-pc-windows-msvc",
        "windows": true,
        "max_bytes": 268435456,
        "entry": "vendor/x86_64-pc-windows-msvc/bin/codex.exe"
      },
      {
        "os": "windows",
        "arch": "aarch64",
        "url": "https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-win32-arm64.tgz",
        "sri": "sha512-Xgm/yL/aXoyP3AGMPKCGf7n0MK6svAjEr9KZCjodbGnhESTLEpxgw13Qotc4swycbqmRVLOTMvArq/jrVOFbcw==",
        "triple": "aarch64-pc-windows-msvc",
        "windows": true,
        "max_bytes": 268435456,
        "entry": "vendor/aarch64-pc-windows-msvc/bin/codex.exe"
      }
    ]
  }"#;
#[test]
fn rt8_codex_row_unchanged() {
    let text = include_str!("../../data/reviewed_releases.json");
    assert!(
        text.contains(CODEX_ROW_REVIEWED),
        "codex row differs from the reviewed row"
    );
}
#[test]
fn rt8_second_runtime_resolves() {
    let mut v = fixture();
    let mut row = v[0].clone();
    row["runtime_id"] = "second.rt".into();
    row["version"] = "1".into();
    for a in row["artifacts"].as_array_mut().unwrap() {
        a["url"] = "https://example.com/pi.tgz".into();
    }
    v.as_array_mut().unwrap().push(row);
    let text = v.to_string();
    let pi = TableAcquisitionAdapter::from_text(&text, "second.rt").unwrap();
    let mut req = request("second.rt");
    req.selected_version = Some("1".into());
    assert_eq!(
        pi.resolve(&req, &Http).unwrap().source,
        "https://example.com/pi.tgz"
    );
    assert_eq!(
        TableAcquisitionAdapter::production()
            .unwrap()
            .resolve(&req, &Http)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
}
#[test]
fn rt8_bad_rows_refused() {
    let mut cases = Vec::new();
    let mut v = fixture();
    let row = v[0].clone();
    v.as_array_mut().unwrap().push(row);
    cases.push(v);
    let mut v = fixture();
    v[0]["artifacts"][0]["url"] = "http://example.com/?secret".into();
    cases.push(v);
    let mut v = fixture();
    v[0]["artifacts"][0]["sri"] = "sha512-secret".into();
    cases.push(v);
    let mut v = fixture();
    v[0]["unknown"] = "secret".into();
    cases.push(v);
    let mut v = fixture();
    let a = v[0]["artifacts"][0].clone();
    v[0]["artifacts"].as_array_mut().unwrap().push(a);
    cases.push(v);
    for v in cases {
        let e = parse(&v.to_string()).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(!format!("{e:?}").contains("secret"));
        assert!(!format!("{e:?}").contains("uwRaOsrY"));
    }
}
#[test]
fn rt8_version_or_channel_mismatch_refused() {
    let a = TableAcquisitionAdapter::production().unwrap();
    let mut r = request("openai.codex");
    r.channel = "other".into();
    let e = a.resolve(&r, &Http).unwrap_err();
    assert_eq!(e, refusal());
    r.channel = "stable".into();
    r.selected_version = Some("other".into());
    assert_eq!(a.resolve(&r, &Http).unwrap_err(), refusal());
}

#[test]
fn rt8_second_runtime_extracts_own_binary() {
    use sha2::{Digest, Sha512};
    use std::io::Write;
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_size(3);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, "package/vendor/pi/bin/pi", &b"bin"[..])
        .unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&tar.into_inner().unwrap()).unwrap();
    let bytes = gzip.finish().unwrap();
    let mut v = fixture();
    v[0]["runtime_id"] = "pi.pi".into();
    for a in v[0]["artifacts"].as_array_mut().unwrap() {
        a["entry"] = "vendor/pi/bin/pi".into();
        a["sri"] = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&bytes))
        )
        .into();
    }
    let adapter = TableAcquisitionAdapter::from_text(&v.to_string(), "pi.pi").unwrap();
    super::super::tests::assert_pi_extraction(&adapter, &bytes);
}

#[test]
fn rt44_redirect_host_parses_and_reaches_the_target() {
    let mut v = fixture();
    v[0]["redirect_host"] = "cdn.example.com".into();
    let target = fetch_target(&v.to_string(), "openai.codex", "linux", "x86_64").unwrap();
    assert_eq!(target.redirect_host.as_deref(), Some("cdn.example.com"));
    let plain = fetch_target(&fixture().to_string(), "openai.codex", "linux", "x86_64").unwrap();
    assert_eq!(plain.redirect_host, None);
}

#[test]
fn rt44_redirect_host_values_are_validated() {
    let long = format!("{}.example.com", "a".repeat(64));
    for bad in [
        "",
        "has space",
        "with:port",
        "http://x.example",
        "trail-.example.com",
        "-lead.example.com",
        "two..dots",
        "under_score.example.com",
        long.as_str(),
    ] {
        let mut v = fixture();
        v[0]["redirect_host"] = bad.into();
        assert!(parse(&v.to_string()).is_err(), "accepted: {bad}");
    }
    let mut v = fixture();
    v[0]["redirect_host"] = serde_json::Value::Null;
    assert!(parse(&v.to_string()).is_err(), "null accepted");
    // A loopback literal parses (fixture rows need it); whether it may be
    // followed is decided when a redirect arrives, not here.
    let mut v = fixture();
    v[0]["redirect_host"] = "127.0.0.1".into();
    assert!(parse(&v.to_string()).is_ok());
}

#[test]
fn rt44_pi_row_declares_the_release_assets_host() {
    let target = fetch_target(embedded_text(), "pi.pi", "linux", "x86_64").unwrap();
    assert_eq!(
        target.redirect_host.as_deref(),
        Some("release-assets.githubusercontent.com")
    );
    for id in [
        "openai.codex",
        "github.copilot",
        "xai.grok",
        "meta.muse",
        "google.agy",
    ] {
        let target = fetch_target(embedded_text(), id, "linux", "x86_64").unwrap();
        assert_eq!(target.redirect_host, None, "{id}");
    }
}

#[test]
fn zip_refusal_text_is_bilingual_with_stable_codes() {
    for (reason, en, zh) in [
        (
            "native_archive_unsafe_path",
            "The archive holds an entry whose path escapes the staging folder.",
            "壓縮檔包含會跳出暫存目錄的路徑。",
        ),
        (
            "native_archive_link",
            "The archive holds a link entry; links are not extracted.",
            "壓縮檔包含連結項目，不會解壓縮連結。",
        ),
        (
            "native_archive_too_large",
            "An archive entry exceeds the extraction size limit.",
            "壓縮檔中有項目超過解壓縮大小上限。",
        ),
        (
            "native_archive_too_many",
            "The archive holds more entries than the extraction limit allows.",
            "壓縮檔中的項目數量超過解壓縮上限。",
        ),
        (
            "native_archive_entry_missing",
            "The expected entry is missing from the archive.",
            "壓縮檔中缺少預期的項目。",
        ),
        (
            "native_archive_unsupported",
            "The archive entry is not a supported regular file.",
            "壓縮檔項目不是支援的一般檔案。",
        ),
    ] {
        assert_eq!(archive::archive_refusal_text(reason, "en"), en);
        assert_eq!(archive::archive_refusal_text(reason, "zh-TW"), zh);
    }
}

#[test]
fn whole_shipped_table_passes_the_pre_download_rule() {
    // An artifact in the table does not by itself admit a platform.
    // Pin the exact gaps in the shipped platform coverage. Every
    // supported version still has to pass before the first byte.
    let table = fixture();
    let floor = wefton_contracts::runtime_list::production_floor().unwrap();
    let rows = table.as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        let runtime = row["runtime_id"].as_str().unwrap();
        let version = row["version"].as_str().unwrap();
        for artifact in row["artifacts"].as_array().unwrap() {
            let target = wefton_contracts::runtime_list::resolve::Target {
                runtime_id: runtime,
                os: artifact["os"].as_str().unwrap(),
                arch: artifact["arch"].as_str().unwrap(),
            };
            let unsupported = matches!(
                (runtime, target.os, target.arch),
                ("openai.codex", "linux" | "windows", "aarch64")
                    | ("google.agy" | "xai.grok" | "pi.pi", "windows", "x86_64")
            );
            assert_eq!(
                wefton_contracts::runtime_list::resolve::pre_download_refusal(
                    &floor, &target, version
                )
                .map(|r| r.reason),
                unsupported.then_some(wefton_contracts::runtime_list::PLATFORM_UNREVIEWED),
                "{runtime} {version} {} {}",
                target.os,
                target.arch
            );
        }
    }
}

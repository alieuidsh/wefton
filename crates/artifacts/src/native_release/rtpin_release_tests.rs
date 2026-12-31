use super::*;
use sha2::{Digest, Sha512};
use std::io::Write;

fn sri(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}
fn single_row_text(source_kind: &str, url: &str, sri: &str, entry: &str, max_bytes: u64) -> String {
    let (os, arch) = super::super::host_platform();
    serde_json::json!([{
        "runtime_id": "rt.pin",
        "channel": "stable",
        "version": "1",
        "source_kind": source_kind,
        "artifacts": [{
            "os": os,
            "arch": arch,
            "url": url,
            "sri": sri,
            "triple": format!("{arch}-{os}-wefton-test"),
            "windows": os == "windows",
            "max_bytes": max_bytes,
            "entry": entry,
        }],
    }])
    .to_string()
}
fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, contents) in entries {
        let mut header = tar::Header::new_ustar();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    let tar = builder.into_inner().unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&tar).unwrap();
    gzip.finish().unwrap()
}

#[test]
fn rtpin_release_rows_parse() {
    let rows = parse(include_str!("../../data/reviewed_releases.json")).unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(
        (&*rows[0].runtime_id, &*rows[0].channel, &*rows[0].version),
        ("openai.codex", "stable", "0.180.0")
    );
    type Expected = (
        &'static str,
        &'static str,
        &'static [(
            &'static str,
            &'static str,
            &'static str,
            u64,
            &'static str,
            &'static str,
        )],
    );
    let expected: [Expected; 5] = [
        (
            "github.copilot",
            "1.0.129",
            &[
                (
                    "linux",
                    "https://registry.npmjs.org/@github/copilot-linux-x64/-/copilot-linux-x64-1.0.129.tgz",
                    "sha512-1LcDFLzfkcIRhGK4nyaPLaASjb28THwld+Q1ZLLihVL1ok1AjRk0y7BRzvVvaefQnd1nDTAybAuq/6/XGqw8Rw==",
                    190840832,
                    "copilot",
                    "npm_tarball",
                ),
                (
                    "windows",
                    "https://registry.npmjs.org/@github/copilot-win32-x64/-/copilot-win32-x64-1.0.129.tgz",
                    "sha512-j+84j4psMS030DJeciojt59YB3XfERP17F9yfBHocqYgEZoamKf8acMeLFVUe3+G3Dzixd+YJ7iFpS+LzcL96w==",
                    161480704,
                    "copilot.exe",
                    "npm_tarball",
                ),
            ],
        ),
        (
            "xai.grok",
            "2.0.31",
            &[
                (
                    "linux",
                    "https://x.ai/cli/unified/agent-host-2.0.31-linux-x86_64",
                    "sha512-8rSe1nVkC0xYdCWVIVqYdROjxX2wbxuTmv1z+bIxekFMTzu5mAcUhd1A0XN9JrTbAXWDlSx7r6Up57u4Qfw8NQ==",
                    368050176,
                    "grok",
                    "https_binary",
                ),
                (
                    "windows",
                    "https://x.ai/cli/unified/agent-host-2.0.31-windows-x86_64.exe",
                    "sha512-07a0+9H2/5HA68/qRauZe0h5Zbnhna4AzpjR/2sGXaOA44jC5JS2FCZ092QWgEfE2ZTg2qdw5M8Mpm22ND8YQQ==",
                    333447168,
                    "grok.exe",
                    "https_binary",
                ),
            ],
        ),
        (
            "meta.muse",
            "1.5.5-R11585.1",
            &[
                (
                    "linux",
                    "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.5.5-R11585.1&file=muse-x86-linux",
                    "sha512-I0TnC1hmqmu3VwHOXou7rggzxi6Dj5hf78KBeK0emTZgXeyCHzWQxeeANmAQ1M9qk6B7+t5JaEr1BaNT4hLRfg==",
                    563085312,
                    "muse",
                    "https_binary",
                ),
                (
                    "windows",
                    "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.5.5-R11585.1&file=muse-x86-windows.exe",
                    "sha512-CezmJnmRnAgNtBvf2yLRVgW2pQDTlyr3LVDqo5VMxsxO03mkRKW4ZBJ62Wwlc+hxa12mmIFk6/iJMklzcxGZYQ==",
                    425721856,
                    "muse.exe",
                    "https_binary",
                ),
            ],
        ),
        (
            "pi.pi",
            "1.12.0",
            &[
                (
                    "linux",
                    "https://github.com/earendil-works/pi/releases/download/v1.12.0/pi-linux-x64.tar.gz",
                    "sha512-ckpA3LrcgIFKQsv3pFoJ2pmbrz7IBJy9nqk+gbyUvluUClz3Pdl8WDHUFUiOBJhdM+WnSRrVzhFKhUl06VHYsg==",
                    59768832,
                    "pi/pi",
                    "https_archive",
                ),
                (
                    "windows",
                    "https://github.com/earendil-works/pi/releases/download/v1.12.0/pi-windows-x64.zip",
                    "sha512-IjwWkO/TLFYjzvS5eyZnG+sOj0J/osO3pU6zuv1COc0swruj6BcColfr1eHaYNSt1pI65ajgH6mb6gp6E6ngXg==",
                    62914560,
                    "pi.exe",
                    "zip",
                ),
            ],
        ),
        (
            "google.agy",
            "1.6.7",
            &[
                (
                    "linux",
                    "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.7-6098544143237120/linux-x64/cli_linux_x64.tar.gz",
                    "sha512-LeIVUNjuv5iyHnxbu0MNrezj3GahrgIcqz/uqy/kK3b8Vyn0RvTXFY9kUiUDS3hGXcvbzaS3yrIFAHRN5Y+6aw==",
                    135266304,
                    "antigravity",
                    "https_archive",
                ),
                (
                    "windows",
                    "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.7-6098544143237120/windows-x64/cli_windows_x64.exe",
                    "sha512-WbzVWBe4jipJnnCe5Fqv6PzXnin1+BwWDM8pLhIp4CfiWSPnFbe1OsBFOxuFgKXn6nMSulxkVaMBjNBy1+nxGg==",
                    337641472,
                    "agy.exe",
                    "https_binary",
                ),
            ],
        ),
    ];
    for (row, (id, version, artifacts)) in rows[1..].iter().zip(expected) {
        assert_eq!(
            (&*row.runtime_id, &*row.channel, &*row.version),
            (id, "stable", version)
        );
        assert_eq!(row.artifacts.len(), artifacts.len());
        for (a, (os, url, sri, max, entry, kind)) in row.artifacts.iter().zip(artifacts) {
            assert_eq!((&*a.os, &*a.arch), (*os, "x86_64"));
            assert_eq!(a.windows, *os == "windows");
            assert_eq!(a.url, *url);
            assert_eq!(a.sri, *sri);
            assert_eq!(a.max_bytes, *max);
            assert_eq!(a.entry, *entry);
            let kind_name = match a.kind {
                SourceKind::NpmTarball => "npm_tarball",
                SourceKind::HttpsArchive => "https_archive",
                SourceKind::HttpsBinary => "https_binary",
                SourceKind::Zip => "zip",
            };
            assert_eq!(kind_name, *kind, "artifact kind of {} {os}", a.entry);
        }
    }
}

#[test]
fn rtpin_https_binary_hash_mismatch_refused() {
    let bytes = b"rtpin-binary-bytes";
    let text = single_row_text(
        "https_binary",
        "https://example.com/grok",
        &sri(b"rtpin-other-bytes"),
        "grok",
        1024,
    );
    let adapter = TableAcquisitionAdapter::from_text(&text, "rt.pin").unwrap();
    super::super::archive::assert_extract_refused_without_landing(&adapter, bytes, "grok");
}

#[test]
fn rtpin_https_archive_hash_mismatch_refused() {
    let bytes = tar_gz(&[("dist-package/cursor-agent", b"bin")]);
    let text = single_row_text(
        "https_archive",
        "https://example.com/c.tar.gz",
        &sri(b"rtpin-other-bytes"),
        "dist-package/cursor-agent",
        1024,
    );
    let adapter = TableAcquisitionAdapter::from_text(&text, "rt.pin").unwrap();
    super::super::archive::assert_extract_refused_without_landing(&adapter, &bytes, "dist-package");
}

#[test]
fn rtpin_unknown_source_kind_refused() {
    let text = single_row_text("ftp_bundle", "https://example.com/x", &sri(b"x"), "x", 8);
    let error = parse(&text).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn rtpin_http_url_refused() {
    let text = single_row_text(
        "https_binary",
        "http://example.com/grok",
        &sri(b"x"),
        "grok",
        8,
    );
    let error = parse(&text).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn rtpin_archive_entry_escape_refused() {
    for entry in [
        "dist-package/../escape",
        "dist-package/./same",
        "/absolute/path",
        "back\\slash",
        "colon:name",
        "sub/name",
    ] {
        let kind = if entry == "sub/name" {
            "https_binary"
        } else {
            "https_archive"
        };
        let text = single_row_text(kind, "https://example.com/x", &sri(b"x"), entry, 8);
        let error = parse(&text).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "entry {entry:?}");
    }
}

#[test]
fn rtpin_https_binary_acquire_fixture() {
    let bytes = b"rtpin-binary-bytes";
    let text = single_row_text(
        "https_binary",
        "https://example.com/grok",
        &sri(bytes),
        "grok",
        bytes.len() as u64,
    );
    let adapter = TableAcquisitionAdapter::from_text(&text, "rt.pin").unwrap();
    super::super::archive::assert_binary_placement(&adapter, bytes, "grok");
}

fn single_kind_row_text(
    source_kind: &str,
    kind: &str,
    url: &str,
    sri: &str,
    entry: &str,
    max_bytes: u64,
) -> String {
    let (os, arch) = super::super::host_platform();
    serde_json::json!([{
        "runtime_id": "rt.pin",
        "channel": "stable",
        "version": "1",
        "source_kind": source_kind,
        "artifacts": [{
            "os": os,
            "arch": arch,
            "url": url,
            "sri": sri,
            "triple": format!("{arch}-{os}-wefton-test"),
            "windows": os == "windows",
            "max_bytes": max_bytes,
            "entry": entry,
            "kind": kind,
        }],
    }])
    .to_string()
}

#[test]
fn rtpin_per_artifact_binary_kind_overrides_archive_row_default() {
    let bytes = b"rtpin-kind-binary-bytes";
    let text = single_kind_row_text(
        "https_archive",
        "https_binary",
        "https://example.com/rtpin-raw",
        &sri(bytes),
        "rtpin-raw",
        bytes.len() as u64,
    );
    let adapter = TableAcquisitionAdapter::from_text(&text, "rt.pin").unwrap();
    super::super::archive::assert_binary_placement(&adapter, bytes, "rtpin-raw");
    let wrong = single_kind_row_text(
        "https_archive",
        "https_binary",
        "https://example.com/rtpin-raw",
        &sri(b"rtpin-kind-other-bytes"),
        "rtpin-raw",
        bytes.len() as u64,
    );
    let adapter = TableAcquisitionAdapter::from_text(&wrong, "rt.pin").unwrap();
    super::super::archive::assert_extract_refused_without_landing(&adapter, bytes, "rtpin-raw");
}

#[test]
fn rtpin_per_artifact_zip_kind_overrides_binary_row_default() {
    use super::super::archive::{TestZipEntry, test_zip_bytes};
    let payload = b"rtpin-kind-zip-payload";
    let bytes = test_zip_bytes(&[TestZipEntry::stored(b"vendor/rtpin", payload, 0o755)]);
    let text = single_kind_row_text(
        "https_binary",
        "zip",
        "https://example.com/rtpin.zip",
        &sri(&bytes),
        "vendor/rtpin",
        bytes.len() as u64,
    );
    let adapter = TableAcquisitionAdapter::from_text(&text, "rt.pin").unwrap();
    super::super::archive::assert_zip_placement(&adapter, &bytes, "vendor/rtpin", payload);
}

#[test]
fn rtpin_unknown_per_artifact_kind_refused() {
    for kind in [
        serde_json::json!("ftp_bundle"),
        serde_json::json!("ZIP"),
        serde_json::json!(""),
        serde_json::json!(42),
    ] {
        let mut v: serde_json::Value = serde_json::from_str(&single_row_text(
            "https_archive",
            "https://example.com/x",
            &sri(b"x"),
            "x",
            8,
        ))
        .unwrap();
        v[0]["artifacts"][0]["kind"] = kind;
        let error = parse(&v.to_string()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    let mut v: serde_json::Value = serde_json::from_str(&single_row_text(
        "https_archive",
        "https://example.com/x",
        &sri(b"x"),
        "x",
        8,
    ))
    .unwrap();
    v[0]["artifacts"][0]["zzz"] = serde_json::json!(1);
    assert_eq!(
        parse(&v.to_string()).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn rtpin_binary_entry_with_slash_refused_for_per_artifact_kind() {
    let text = single_kind_row_text(
        "https_archive",
        "https_binary",
        "https://example.com/x",
        &sri(b"x"),
        "sub/name",
        8,
    );
    assert_eq!(parse(&text).unwrap_err().code, ErrorCode::InvalidInput);
}

#[test]
fn rtpin_https_archive_acquire_fixture() {
    let bytes = tar_gz(&[
        ("dist-package/cursor-agent", b"bin"),
        ("dist-package/worker", b"w"),
    ]);
    let text = single_row_text(
        "https_archive",
        "https://example.com/c.tar.gz",
        &sri(&bytes),
        "dist-package/cursor-agent",
        bytes.len() as u64,
    );
    let adapter = TableAcquisitionAdapter::from_text(&text, "rt.pin").unwrap();
    super::super::archive::assert_archive_placement(
        &adapter,
        &bytes,
        "dist-package/cursor-agent",
        b"bin",
    );
}

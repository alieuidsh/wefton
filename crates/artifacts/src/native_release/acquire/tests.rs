use super::archive;
use base64::Engine as _;
use sha2::{Digest, Sha512};
use std::io::Write;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn stage() -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new("wefton-acq")
}
fn fixture(path: &str, kind: tar::EntryType) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_ustar();
    h.set_size(if kind.is_file() { 3 } else { 0 });
    h.set_mode(0o755);
    h.set_entry_type(kind);
    if kind.is_symlink() {
        h.set_link_name("elsewhere").unwrap();
    }
    h.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
    h.set_cksum();
    builder
        .append(
            &h,
            if kind.is_file() {
                &b"bin"[..]
            } else {
                &b""[..]
            },
        )
        .unwrap();
    let tar = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}
fn sri(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}
fn binary() -> &'static str {
    "package/vendor/x86_64-unknown-linux-musl/bin/codex"
}

#[test]
fn sri_match_mismatch_and_bounds() {
    let dir = stage();
    let bytes = fixture(binary(), tar::EntryType::Regular);
    let path = dir.join("archive");
    std::fs::write(&path, &bytes).unwrap();
    assert!(
        archive::verify_file(
            &path,
            &sri(&bytes),
            bytes.len() as u64,
            Some(bytes.len() as u64)
        )
        .is_ok()
    );
    assert!(archive::verify_file(&path, &sri(b"other"), bytes.len() as u64, None).is_err());
}

pub(in crate::native_release) fn transfer_refused(case: &str) -> bool {
    let dir = stage();
    let bytes = fixture(binary(), tar::EntryType::Regular);
    let p = dir.join("archive");
    let (contents, limit, count) = match case {
        "truncated" => (
            &bytes[..bytes.len() - 1],
            bytes.len() as u64,
            (bytes.len() - 1) as u64,
        ),
        "oversized" => (&bytes[..], (bytes.len() - 1) as u64, bytes.len() as u64),
        "count" => (&bytes[..], bytes.len() as u64, bytes.len() as u64 + 1),
        _ => unreachable!(),
    };
    std::fs::write(&p, contents).unwrap();
    archive::verify_file(&p, &sri(&bytes), limit, Some(count)).is_err()
}

#[test]
fn extraction_guards_and_prefix() {
    for (path, kind, succeeds) in [
        (binary(), tar::EntryType::Regular, true),
        ("package/../escape", tar::EntryType::Regular, false),
        ("package/link", tar::EntryType::Symlink, false),
        ("package/other", tar::EntryType::Regular, false),
    ] {
        let dir = stage();
        let result = archive::extract(
            &dir,
            &fixture(path, kind),
            "vendor/x86_64-unknown-linux-musl/bin/codex",
        );
        assert_eq!(result.is_ok(), succeeds);
        if let Ok(result) = result {
            assert!(
                result
                    .executable
                    .ends_with("extracted/vendor/x86_64-unknown-linux-musl/bin/codex")
            );
            assert_eq!(std::fs::read(result.executable).unwrap(), b"bin");
        }
    }
}

#[test]
fn extraction_cap_is_total_and_removes_partial_output() {
    let mut builder = tar::Builder::new(Vec::new());
    for path in [binary(), "package/other"] {
        let mut header = tar::Header::new_ustar();
        header.set_size(3);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, path, &b"bin"[..]).unwrap();
    }
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&builder.into_inner().unwrap()).unwrap();
    let bytes = gzip.finish().unwrap();
    for (limit, succeeds) in [(5, false), (6, true)] {
        let dir = stage();
        let result = archive::extract_with_limit(
            &dir,
            &bytes,
            "vendor/x86_64-unknown-linux-musl/bin/codex",
            limit,
        );
        assert_eq!(result.is_ok(), succeeds);
        if !succeeds {
            assert!(!dir.join("extracted").exists());
        }
    }
}

fn many_file_tar(fillers: usize, last: &str) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for n in 0..fillers {
        let mut header = tar::Header::new_ustar();
        header.set_size(1);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("package/f{n:04}"), &b"x"[..])
            .unwrap();
    }
    let mut header = tar::Header::new_ustar();
    header.set_size(1);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, last, &b"x"[..]).unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&builder.into_inner().unwrap()).unwrap();
    gzip.finish().unwrap()
}

#[test]
fn tar_entry_count_cap_holds_at_and_over_the_limit() {
    let wanted = binary().strip_prefix("package/").unwrap().to_owned();
    let last = format!("package/{wanted}");
    let dir = stage();
    let error = archive::extract_with_limit(&dir, &many_file_tar(4096, &last), &wanted, u64::MAX)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("native_archive_too_many".into()))
    );
    assert!(!dir.join("codex-extracted").exists());
    let dir = stage();
    let staged =
        archive::extract_with_limit(&dir, &many_file_tar(4095, &last), &wanted, u64::MAX).unwrap();
    assert!(staged.executable.ends_with(&wanted));
    assert_eq!(std::fs::read(staged.executable).unwrap(), b"x");
}

#[test]
fn zip_oversized_entry_refused_with_limit_and_cleanup() {
    let bytes =
        archive::test_zip_bytes(&[archive::TestZipEntry::stored(b"big", &[7u8; 32], 0o644)]);
    let dir = stage();
    let error = archive::extract_zip_with_limit(&dir, &bytes, "big", 16).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("native_archive_too_large".into()))
    );
    assert_eq!(
        error.message,
        archive::archive_refusal_text("native_archive_too_large", "en")
    );
    assert!(!dir.join("zip-extracted").exists());
}

pub(super) fn assert_pi_extraction(adapter: &dyn super::AcquisitionAdapter, bytes: &[u8]) {
    let dir = stage();
    let path = dir.join("archive");
    std::fs::write(&path, bytes).unwrap();
    let result = adapter.extract(&dir, &[path]).unwrap();
    assert!(result.executable.ends_with("vendor/pi/bin/pi"));
    assert_eq!(std::fs::read(result.executable).unwrap(), b"bin");
}

pub(in crate::native_release) fn listed_archive(provider: &mut super::AcquisitionProvider) {
    use super::AcquisitionAdapter;
    for (triple, name) in [
        ("x86_64-unknown-linux-musl", "codex"),
        ("x86_64-pc-windows-msvc", "codex.exe"),
    ] {
        let mut list = wefton_contracts::runtime_list::production_floor().unwrap();
        let block = list
            .clis
            .iter_mut()
            .find(|b| b.runtime_id == "openai.codex")
            .unwrap();
        let row = &mut block.versions[0].platforms[0];
        row.os = std::env::consts::OS.into();
        row.arch = std::env::consts::ARCH.into();
        let expected = format!("vendor/{triple}/bin/{name}");
        let bytes = fixture(&format!("package/{expected}"), tar::EntryType::Regular);
        row.archive_sri = Some(sri(&bytes));
        row.package_root = Some(format!("package/vendor/{triple}"));
        row.executable.relpath = format!("bin/{name}");
        block.versions[0].platforms.truncate(1);
        provider.fixture_list = Some(list);
        let dir = stage();
        let path = dir.join("archive");
        std::fs::write(&path, &bytes).unwrap();
        let result = provider.extract(&dir, &[path]).unwrap();
        assert!(result.executable.ends_with(expected));
        assert_eq!(std::fs::read(result.executable).unwrap(), b"bin");
    }
}
#[test]
fn crartifacts_23_maximum_limit() {
    let dir = stage();
    let path = dir.join("file");
    std::fs::write(&path, b"ok").unwrap();
    let result = archive::verify_file(&path, &sri(b"ok"), u64::MAX, Some(2));
    assert_eq!(result.unwrap(), b"ok");
}

use wefton_foundation::core_error::WeftonError;

/// Serves one archive that is already on disk.
struct OneArchive(std::path::PathBuf);

impl wefton_execution_ports::http::HttpPort for OneArchive {
    fn transfer_from_hosts(
        &self,
        request: &wefton_execution_ports::http::HttpTransferRequest,
        _: &[String],
        _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
        let staged = request.staging_destination.join("archive");
        let bytes_written = std::fs::copy(&self.0, &staged).unwrap();
        Ok(wefton_execution_ports::http::HttpTransferResult {
            source_ref: request.source_ref.clone(),
            staged_path: staged,
            bytes_written,
            sha256: String::new(),
        })
    }
    fn transfer(
        &self,
        _: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
        unreachable!("downloads name their hosts")
    }
}

/// `WEFTON_PI_ARCHIVE` names pi's reviewed Linux release archive. Without it the test says that
/// it was skipped; it never downloads.
#[test]
fn the_reviewed_pi_archive_unpacks_with_its_whole_folder() {
    let Some(archive) = std::env::var_os("WEFTON_PI_ARCHIVE")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_file())
    else {
        // Where real things must be there, a skip must not look like a pass.
        assert!(
            std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
            "WEFTON_REQUIRE_REAL_BWRAP=1 but the pi archive is missing: WEFTON_PI_ARCHIVE must \
             name pi's reviewed Linux release archive, a file that is there"
        );
        eprintln!("SKIPPED: WEFTON_PI_ARCHIVE does not name the reviewed pi archive");
        return;
    };
    let data = wefton_testkit::TempDir::new("pi-archive");
    // The gate supplies the same reviewed 1.10.0 fixture as pi_real_turn.
    // Its archive and executable pins travel together, independently of latest.
    const PI_FIXTURE: &str = r#"[{
        "runtime_id":"pi.pi","channel":"stable","version":"1.10.0",
        "source_kind":"https_archive","redirect_host":"release-assets.githubusercontent.com",
        "artifacts":[{
            "os":"linux","arch":"x86_64","windows":false,
            "url":"https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz",
            "sri":"sha512-cXd9A+TYrrmjEu/WR8Eq2Xd0uILsmySRBdRPq94RaXN4VQIYk2iHYt0ZDagmV/KotggqrHPHFxoepyMIah37Pg==",
            "triple":"x86_64-unknown-linux-gnu","max_bytes":59768832,"entry":"pi/pi"
        }]
    }]"#;
    let outcome = super::fetch::fetch_from_table(
        PI_FIXTURE,
        &super::fetch::FetchRequest {
            runtime_id: "pi.pi",
            os: "linux",
            arch: "x86_64",
            data_dir: &data,
            deadline: std::time::Duration::from_secs(600),
            exclusion: None,
        },
        &OneArchive(archive),
    )
    .unwrap();
    let folder = outcome.executable.parent().unwrap();
    assert!(outcome.executable.ends_with("pi/pi"));
    for part in ["theme", "native", "export-html", "photon_rs_bg.wasm"] {
        assert!(folder.join(part).exists(), "{part}");
    }
    let hash = wefton_foundation::sha256_hex(&std::fs::read(&outcome.executable).unwrap());
    assert_eq!(
        hash,
        "751cbf0ae60a3783a90c9490798cfdd79fa2e49fda1125ea8a87658af6a1b4f2"
    );
    println!("unpacked {} sha256 {hash}", outcome.version);
}

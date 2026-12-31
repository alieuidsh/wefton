//! Make a signed TEST runtime-list envelope for the fresh-install rehearsal.
//!
//! The key is a fixed, public test key: it can never verify against the
//! production trust roots, and production builds never trust it. The
//! envelope carries the compiled floor plus fresh dates, so
//! `scripts/package-release.sh` in `WEFTON_RELEASE_TEST_KEY` mode accepts it.
//!
//! Usage: make_test_release_envelope <envelope-out> [key-id] [--stand-in <path> <version>]
//! Prints `WEFTON_RELEASE_TEST_KEY=<key_id>:<base64 public key>` on stdout.
//! A custom key id exercises the test-key guards with ids that must be
//! refused; the key stays the fixed public test seed either way.
//!
//! `--stand-in` adds one vendor stand-in row for the fresh-install
//! rehearsal: the bytes at <path> (the test tree's stand-in speaking the
//! meta.muse protocol) become a meta-manifest row for meta.muse at
//! <version>, built with the same document types the release verifies.
//! The row's manifest URL names the rehearsal, so the production release
//! check refuses it (see `rehearsal_hint`).
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::Digest as _;
use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, ListDocument, PlatformRow, REHEARSAL_MANIFEST_PREFIX,
    VersionRow, render_document,
};
use wefton_contracts::runtime_list::production_floor;

const KEY_ID: &str = "wefton-fresh-rehearsal-test";
const STAND_IN_RUNTIME: &str = "meta.muse";
const STAND_IN_PROTOCOL: &str = "meta.muse.one-shot.v1";
const STAND_IN_MIN_VERSION: &str = "1.4.14-R7309.1";
// Fixed public seed. This key signs test envelopes only; it is printed on
// every run and must never verify in a production path.
const SEED: [u8; 32] = [
    0x3f, 0x8a, 0x11, 0xc4, 0x77, 0x2e, 0x9b, 0x50, 0xd6, 0x05, 0xe1, 0xaa, 0x4c, 0x13, 0x88, 0xf2,
    0x6d, 0x39, 0xa7, 0x0b, 0x5c, 0xe4, 0x91, 0x2f, 0x80, 0x1d, 0x63, 0xb5, 0xd8, 0x4e, 0x70, 0x26,
];

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn utc_string(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn add_stand_in_row(
    document: &mut ListDocument,
    path: &std::path::Path,
    version: &str,
) -> Result<(), String> {
    let want = semver::Version::parse(version)
        .map_err(|_| format!("stand-in version `{version}` is not a semantic version"))?;
    let bytes = std::fs::read(path)
        .map_err(|error| format!("cannot read stand-in {}: {error}", path.display()))?;
    let digest = hex(&sha2::Sha256::digest(&bytes));
    let row = VersionRow {
        version: version.into(),
        admission: "signed".into(),
        // The rehearsal packages x86_64 Linux only; the row names that platform.
        platforms: vec![PlatformRow {
            download: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            npm_platform_version: None,
            archive_sri: None,
            package_root: None,
            replaces: None,
            manifest_sha256: Some(digest.clone()),
            manifest_url: Some(format!(
                "{REHEARSAL_MANIFEST_PREFIX}wefton-fresh/muse-stand-in"
            )),
            executable: FileEntry {
                relpath: "muse".into(),
                sha256: digest,
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,
        }],
    };
    match document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == STAND_IN_RUNTIME)
    {
        Some(block) => {
            let floor = semver::Version::parse(&block.min_version)
                .map_err(|_| format!("floor minimum `{}` does not parse", block.min_version))?;
            if want < floor {
                return Err(format!(
                    "stand-in version `{version}` is below the floor minimum {}",
                    block.min_version
                ));
            }
            if block.versions.iter().any(|row| row.version == version) {
                return Err(format!("stand-in version `{version}` is already listed"));
            }
            block.versions.push(row);
        }
        None => {
            let floor = semver::Version::parse(STAND_IN_MIN_VERSION)
                .map_err(|_| "stand-in minimum does not parse".to_owned())?;
            if want < floor {
                return Err(format!(
                    "stand-in version `{version}` is below the minimum {STAND_IN_MIN_VERSION}"
                ));
            }
            document.clis.push(CliBlock {
                runtime_id: STAND_IN_RUNTIME.into(),
                protocol_id: STAND_IN_PROTOCOL.into(),
                min_version: STAND_IN_MIN_VERSION.into(),
                vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
                npm_package: None,
                versions: vec![row],
            });
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut positional: Vec<String> = Vec::new();
    let mut stand_in: Option<(std::path::PathBuf, String)> = None;
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == "--stand-in" {
            let (Some(path), Some(version)) = (raw.get(index + 1), raw.get(index + 2)) else {
                eprintln!("--stand-in needs <path> and <version>");
                return ExitCode::from(2);
            };
            stand_in = Some((std::path::PathBuf::from(path), version.clone()));
            index += 3;
        } else if raw[index].starts_with("--") {
            eprintln!("unknown flag: {}", raw[index]);
            return ExitCode::from(2);
        } else {
            positional.push(raw[index].clone());
            index += 1;
        }
    }
    let Some(out) = positional.first().cloned() else {
        eprintln!(
            "usage: make_test_release_envelope <envelope-out> [key-id] [--stand-in <path> <version>]"
        );
        return ExitCode::from(2);
    };
    if positional.len() > 2 {
        eprintln!(
            "usage: make_test_release_envelope <envelope-out> [key-id] [--stand-in <path> <version>]"
        );
        return ExitCode::from(2);
    }
    let key_id = positional.get(1).cloned().unwrap_or_else(|| KEY_ID.into());
    if key_id.is_empty() || key_id.len() > 128 {
        eprintln!("key id must be 1..=128 characters");
        return ExitCode::from(2);
    }
    let pair = Ed25519KeyPair::from_seed_unchecked(&SEED).expect("valid test seed");
    let mut document = match production_floor() {
        Ok(document) => document,
        Err(error) => {
            eprintln!("invalid runtime list floor: {}", error.detail);
            return ExitCode::FAILURE;
        }
    };
    let now = now_seconds();
    document.sequence = document.sequence.saturating_add(1);
    // The release gate needs issued_at near now and expiry within
    // (14 days, 90 days]; sixty days keeps both checks green.
    document.issued_at = utc_string(now - 60);
    document.expires_at = utc_string(now + 60 * 86_400);
    if let Some((path, version)) = &stand_in
        && let Err(error) = add_stand_in_row(&mut document, path, version)
    {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    let payload = render_document(&document);
    let signature = pair.sign(&payload);
    let engine = base64::engine::general_purpose::STANDARD;
    let envelope = serde_json::json!({
        "key_id": key_id,
        "payload": engine.encode(payload),
        "signature": engine.encode(signature.as_ref()),
    });
    if let Err(error) = std::fs::write(&out, serde_json::to_vec(&envelope).unwrap()) {
        eprintln!("cannot write {out}: {error}");
        return ExitCode::FAILURE;
    }
    println!(
        "WEFTON_RELEASE_TEST_KEY={key_id}:{}",
        engine.encode(pair.public_key().as_ref())
    );
    ExitCode::SUCCESS
}

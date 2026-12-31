use std::io::Read;

use base64::Engine as _;
use sha2::{Digest, Sha256, Sha512};
use wefton_contracts::runtime_list::admissions::VendorEvidence;
use wefton_contracts::runtime_list::document::EvidenceKind;
use wefton_contracts::runtime_list::verify::{NpmKey, verify_npm_signature_full};

use super::runtime_fetch::RuntimeFetchPort;

pub(crate) const NPM_REGISTRY: &str = "https://registry.npmjs.org";
pub(crate) const MAX_DOCUMENT: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_TARBALL: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EvidenceOutcome {
    Verified(VendorEvidence),
    Offline(String),
    Failed(String),
    /// The vendor's archive is larger, has more entries or deeper paths
    /// than the client checks.
    Unbounded(String),
}

pub(crate) struct NpmCheck<'a> {
    pub package: &'a str,
    pub platform_version: &'a str,
    pub package_root: &'a str,
    pub files: &'a [(String, String)],
}

// The Windows Codex executable alone is about 360 MiB, and its package
// unpacks to about 480 MiB; the bounds leave room for that, no more.
const MAX_MEMBER_BYTES: u64 = 512 * 1024 * 1024;
/// Every unpacked byte counts against this bound: headers, long-name and
/// extension records, links, directories, padding and file data alike.
const MAX_SCAN_BYTES: u64 = 1024 * 1024 * 1024;
/// Headers of every kind, regular or not, long-name, long-link and
/// extension records included.
pub(crate) const MAX_ARCHIVE_ENTRIES: usize = 20_000;
pub(crate) const MAX_PATH_BYTES: usize = 1024;
pub(crate) const MAX_PATH_DEPTH: usize = 32;

/// Why an archive scan stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScanStop {
    Unbounded(String),
    Failed(String),
}

/// The decompressed stream, counted byte by byte against the scan bound and
/// the caller's deadline, whatever the tar reader does with the bytes.
struct CountedStream<R> {
    inner: R,
    scanned: std::rc::Rc<std::cell::Cell<u64>>,
    end: std::time::Instant,
}

impl<R: Read> Read for CountedStream<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if std::time::Instant::now() >= self.end {
            return Err(std::io::Error::other("verification exceeded its deadline"));
        }
        let size = self.inner.read(buffer)?;
        let total = self.scanned.get().saturating_add(size as u64);
        self.scanned.set(total);
        if total > MAX_SCAN_BYTES {
            return Err(std::io::Error::other(UNBOUNDED_BYTES));
        }
        Ok(size)
    }
}

const UNBOUNDED_BYTES: &str = "tarball: scan exceeds the byte bound";

fn tar_error(error: std::io::Error) -> ScanStop {
    let detail = format!("tarball: {error}");
    if error.to_string() == UNBOUNDED_BYTES {
        ScanStop::Unbounded(UNBOUNDED_BYTES.into())
    } else {
        ScanStop::Failed(detail)
    }
}

/// A path the client is willing to look at: bounded length and depth.
pub(crate) fn path_within_bounds(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES && path.split('/').count() <= MAX_PATH_DEPTH
}

/// Count every header in the archive, the long-name, long-link and
/// extension records included, which the reader below folds into the
/// member they describe. A raw pass over the same decompressed bytes, under
/// the same byte bound and deadline.
fn count_raw_headers(tarball: &[u8], end: std::time::Instant) -> Result<(), ScanStop> {
    let stream = CountedStream {
        inner: flate2::read::GzDecoder::new(tarball),
        scanned: std::rc::Rc::new(std::cell::Cell::new(0u64)),
        end,
    };
    let mut archive = tar::Archive::new(stream);
    let mut count = 0usize;
    for header in archive.entries().map_err(tar_error)?.raw(true) {
        if std::time::Instant::now() >= end {
            return Err(ScanStop::Failed(
                "verification exceeded its deadline".into(),
            ));
        }
        header.map_err(tar_error)?;
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            return Err(ScanStop::Unbounded("tarball: too many entries".into()));
        }
    }
    Ok(())
}

fn tarball_hashes(
    tarball: &[u8],
    package_root: &str,
    files: &[(String, String)],
    end: std::time::Instant,
) -> Result<Vec<Option<String>>, ScanStop> {
    count_raw_headers(tarball, end)?;
    let mut found = vec![None; files.len()];
    let wanted: std::collections::HashMap<String, usize> = files
        .iter()
        .enumerate()
        .map(|(index, (relpath, _))| (format!("{package_root}/{relpath}"), index))
        .collect();
    let scanned = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let stream = CountedStream {
        inner: flate2::read::GzDecoder::new(tarball),
        scanned: scanned.clone(),
        end,
    };
    let mut archive = tar::Archive::new(stream);
    let entries = archive.entries().map_err(tar_error)?;
    let mut seen = std::collections::HashSet::new();
    // The entry bound was applied to every raw header above; this pass
    // checks each member's path and hashes the files asked for.
    for entry in entries {
        if std::time::Instant::now() >= end {
            return Err(ScanStop::Failed(
                "verification exceeded its deadline".into(),
            ));
        }
        let mut entry = entry.map_err(tar_error)?;
        let raw = entry.path_bytes();
        let path = String::from_utf8_lossy(&raw).into_owned();
        if !path_within_bounds(&path) {
            return Err(ScanStop::Unbounded(
                "tarball: a path is too long or too deep".into(),
            ));
        }
        // Two entries for one name, or two names one file system folds
        // into one, leave which bytes an install holds undecided.
        if !seen.insert(path.trim_end_matches('/').to_lowercase()) {
            return Err(ScanStop::Failed(format!("tarball: {path} appears twice")));
        }
        let regular = entry.header().entry_type() == tar::EntryType::Regular;
        let index = if regular {
            wanted.get(&path).copied()
        } else {
            None
        };
        let mut digest = Sha256::new();
        let mut member: u64 = 0;
        let mut chunk = [0u8; 8192];
        loop {
            match entry.read(&mut chunk) {
                Ok(0) => break,
                Ok(size) => {
                    member = member.saturating_add(size as u64);
                    if member > MAX_MEMBER_BYTES {
                        return Err(ScanStop::Unbounded(UNBOUNDED_BYTES.into()));
                    }
                    if index.is_some() {
                        digest.update(&chunk[..size]);
                    }
                }
                Err(error) => return Err(tar_error(error)),
            }
        }
        if let Some(index) = index {
            found[index] = Some(wefton_contracts::runtime_list::hex(&digest.finalize()));
        }
    }
    Ok(found)
}

fn sha512_with_deadline(bytes: &[u8], end: std::time::Instant) -> Option<Vec<u8>> {
    let mut digest = Sha512::new();
    for chunk in bytes.chunks(1024 * 1024) {
        if std::time::Instant::now() >= end {
            return None;
        }
        digest.update(chunk);
    }
    Some(digest.finalize().to_vec())
}

pub(crate) fn npm_evidence(
    fetch: &dyn RuntimeFetchPort,
    keys: &[NpmKey],
    check: &NpmCheck<'_>,
    end: std::time::Instant,
) -> EvidenceOutcome {
    if std::time::Instant::now() >= end {
        return EvidenceOutcome::Failed("verification exceeded its deadline".into());
    }
    let url = format!(
        "{NPM_REGISTRY}/{}/{}",
        check.package, check.platform_version
    );
    let document = match fetch.fetch(&url, MAX_DOCUMENT) {
        Ok(bytes) => bytes,
        Err(detail) => return EvidenceOutcome::Offline(detail),
    };
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(&document) else {
        return EvidenceOutcome::Failed("the registry document is not JSON".into());
    };
    let dist = &document["dist"];
    let (Some(integrity), Some(tarball_url)) =
        (dist["integrity"].as_str(), dist["tarball"].as_str())
    else {
        return EvidenceOutcome::Failed("the registry document has no dist.integrity".into());
    };
    let signatures: Vec<(String, String)> = dist["signatures"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    Some((
                        item["keyid"].as_str()?.to_owned(),
                        item["sig"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let Some((keyid, signature)) = verify_npm_signature_full(
        keys,
        check.package,
        check.platform_version,
        integrity,
        &signatures,
    ) else {
        return EvidenceOutcome::Failed("no registry signature verifies".into());
    };
    if !tarball_url.starts_with("https://") {
        return EvidenceOutcome::Failed("the tarball URL is not https".into());
    }
    let tarball = match fetch.fetch(tarball_url, MAX_TARBALL) {
        Ok(bytes) => bytes,
        Err(detail) => return EvidenceOutcome::Offline(detail),
    };
    let Some(digest) = sha512_with_deadline(&tarball, end) else {
        return EvidenceOutcome::Failed("verification exceeded its deadline".into());
    };
    let actual = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    );
    if actual != integrity {
        return EvidenceOutcome::Failed("the tarball does not match the signed integrity".into());
    }
    let hashes = match tarball_hashes(&tarball, check.package_root, check.files, end) {
        Ok(hashes) => hashes,
        Err(ScanStop::Unbounded(detail)) => return EvidenceOutcome::Unbounded(detail),
        Err(ScanStop::Failed(detail)) => return EvidenceOutcome::Failed(detail),
    };
    for ((relpath, local), packaged) in check.files.iter().zip(hashes) {
        if packaged.as_deref() != Some(local.as_str()) {
            return EvidenceOutcome::Failed(format!("{relpath} differs from the signed package"));
        }
    }
    EvidenceOutcome::Verified(VendorEvidence {
        kind: EvidenceKind::NpmRegistrySignature.as_str().into(),
        package: check.package.into(),
        npm_platform_version: check.platform_version.into(),
        integrity: integrity.into(),
        keyid,
        // The exact signature checked above: launch re-checks it against
        // the pinned keys before granting endpoints.
        signature,
    })
}

const MAX_VERSION_FILE: u64 = 64 * 1024;

/// The release an installed vendor package names in its policy version file,
/// read without running anything. The file's hash is checked against the
/// signed package together with the executable, so the version itself comes
/// from the vendor's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstalledVersion {
    pub version: String,
    pub relpath: String,
    pub sha256: String,
}

/// The folder the vendor package unpacked into, when `executable` sits at
/// the policy's place in it.
pub(crate) fn install_root(
    executable: &std::path::Path,
    platform: &wefton_contracts::runtime_list::policy::PolicyPlatform,
) -> Option<std::path::PathBuf> {
    let depth = std::path::Path::new(&platform.executable)
        .components()
        .count();
    let root = executable.ancestors().nth(depth)?;
    (root.join(&platform.executable) == executable).then(|| root.to_path_buf())
}

pub(crate) const MAX_INSTALLED_FILES: usize = 4096;

/// Why an installed package cannot be listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ListingStop {
    /// More files, longer or deeper paths than the client checks.
    Unbounded,
    /// A link or another entry that is neither a folder nor a plain file,
    /// or a name that is not text; the relative path names it.
    NotPlain(String),
}

/// Every file under an installed package, as `/`-separated relative paths,
/// sorted. Links and special files are refused: a package the client
/// verified holds plain files and folders only.
pub(crate) fn installed_files(
    root: &std::path::Path,
    end: std::time::Instant,
) -> Result<Vec<String>, ListingStop> {
    let mut files = Vec::new();
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        if std::time::Instant::now() >= end {
            return Err(ListingStop::Unbounded);
        }
        let entries = std::fs::read_dir(&directory)
            .map_err(|_| ListingStop::NotPlain(prefix.trim_end_matches('/').to_owned()))?;
        for entry in entries {
            let entry = entry.map_err(|_| ListingStop::NotPlain(prefix.clone()))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| ListingStop::NotPlain(prefix.clone()))?;
            let relpath = format!("{prefix}{name}");
            if !path_within_bounds(&relpath) {
                return Err(ListingStop::Unbounded);
            }
            let metadata = std::fs::symlink_metadata(entry.path())
                .map_err(|_| ListingStop::NotPlain(relpath.clone()))?;
            if super::host_pin::path_has_reparse(&entry.path()) {
                return Err(ListingStop::NotPlain(relpath));
            }
            // Wefton's own lock file is never package content: sessions
            // create and hold it in fetched and snapshot copies, and the
            // vendor never sees it. One function decides for every
            // installed-tree walk: anything else with that name stays in
            // the listing and marks the tree changed.
            if wefton_foundation::install_lock::excluded(&relpath, &metadata) {
                continue;
            }
            if metadata.is_dir() {
                pending.push((entry.path(), format!("{relpath}/")));
            } else if metadata.is_file() {
                files.push(relpath);
                if files.len() > MAX_INSTALLED_FILES {
                    return Err(ListingStop::Unbounded);
                }
            } else {
                return Err(ListingStop::NotPlain(relpath));
            }
        }
    }
    files.sort();
    Ok(files)
}

pub(crate) fn installed_version(
    executable: &std::path::Path,
    platform: &wefton_contracts::runtime_list::policy::PolicyPlatform,
) -> Option<InstalledVersion> {
    let relpath = platform.version_file.as_ref()?;
    let root = install_root(executable, platform)?;
    let path = root.join(relpath);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_VERSION_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .ok()?
        .take(MAX_VERSION_FILE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_VERSION_FILE {
        return None;
    }
    let document: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let named = document.get("version")?.as_str()?;
    let version = match &platform.npm_platform {
        Some(suffix) => named.strip_suffix(&format!("-{suffix}")).unwrap_or(named),
        None => named,
    };
    let parsed = wefton_contracts::runtime_list::resolve::parse_version(version).ok()?;
    if parsed.to_string() != version {
        return None;
    }
    Some(InstalledVersion {
        version: version.to_owned(),
        relpath: relpath.clone(),
        sha256: wefton_contracts::runtime_list::hex(&Sha256::digest(&bytes)),
    })
}

/// A vendor package verified before the executable ran: the registry
/// signature, the archive digest and every listed file hash matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreVerified {
    pub version: String,
    pub evidence: VendorEvidence,
    pub files: Vec<(String, String)>,
}

impl PreVerified {
    /// The pinned files still match what was verified against the package.
    pub(crate) fn covers(&self, files: &[(String, String)]) -> bool {
        files.iter().all(|file| self.files.contains(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_entry::runtime_test_support::tarball;

    fn live_end() -> std::time::Instant {
        std::time::Instant::now() + std::time::Duration::from_secs(120)
    }

    #[test]
    fn tarball_scan_counts_every_byte_and_expires() {
        let scanned = std::rc::Rc::new(std::cell::Cell::new(MAX_SCAN_BYTES - 10));
        let mut stream = CountedStream {
            inner: &[0u8; 100][..],
            scanned: scanned.clone(),
            end: live_end(),
        };
        assert!(std::io::copy(&mut stream, &mut std::io::sink()).is_err());
        let scanned = std::rc::Rc::new(std::cell::Cell::new(100));
        let mut stream = CountedStream {
            inner: &[0u8; 100][..],
            scanned: scanned.clone(),
            end: live_end(),
        };
        assert_eq!(
            std::io::copy(&mut stream, &mut std::io::sink()).unwrap(),
            100
        );
        assert_eq!(scanned.get(), 200);
        let member = b"binary-bytes".as_slice();
        let files = [(String::from("bin/tool"), String::from("x"))];
        let filler = vec![0u8; 48 * 1024 * 1024];
        let archive = tarball(&[("package/bin/tool", member), ("package/filler", &filler)]);
        drop(filler);
        let hashes = tarball_hashes(&archive, "package", &files, live_end()).expect("scans");
        assert_eq!(hashes.len(), 1);
        assert!(hashes[0].is_some());
        let past = std::time::Instant::now() - std::time::Duration::from_secs(1);
        assert!(tarball_hashes(&archive, "package", &files, past).is_err());
    }

    fn built(entries: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        entries(&mut builder);
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        gz.finish().unwrap()
    }

    fn regular(builder: &mut tar::Builder<Vec<u8>>, path: &str, bytes: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, path, bytes).unwrap();
    }

    fn wanted() -> [(String, String); 1] {
        [(String::from("bin/tool"), String::from("x"))]
    }

    #[test]
    fn tarball_scan_counts_non_regular_entries_against_the_entry_bound() {
        let archive = built(|builder| {
            regular(builder, "package/bin/tool", b"tool");
            for index in 0..MAX_ARCHIVE_ENTRIES {
                let mut header = tar::Header::new_gnu();
                header.set_size(0);
                header.set_mode(0o777);
                if index % 2 == 0 {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_link_name("tool").unwrap();
                    builder
                        .append_data(&mut header, format!("package/l{index}"), &[][..])
                        .unwrap();
                } else {
                    header.set_entry_type(tar::EntryType::Directory);
                    builder
                        .append_data(&mut header, format!("package/d{index}/"), &[][..])
                        .unwrap();
                }
            }
        });
        let stop = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap_err();
        assert!(matches!(stop, ScanStop::Unbounded(_)), "{stop:?}");
        // One entry fewer is within the bound.
        let archive = built(|builder| {
            regular(builder, "package/bin/tool", b"tool");
            for index in 0..MAX_ARCHIVE_ENTRIES - 1 {
                let mut header = tar::Header::new_gnu();
                header.set_size(0);
                header.set_mode(0o777);
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_link_name("tool").unwrap();
                builder
                    .append_data(&mut header, format!("package/l{index}"), &[][..])
                    .unwrap();
            }
        });
        let hashes = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap();
        assert!(hashes[0].is_some());
    }

    #[test]
    fn tarball_scan_counts_extension_headers_against_the_entry_bound() {
        // Each file is preceded by its own extension record: 10,001 files,
        // over 20,000 headers, though the reader returns only the files.
        let files = MAX_ARCHIVE_ENTRIES / 2 + 1;
        let archive = built(|builder| {
            regular(builder, "package/bin/tool", b"tool");
            for index in 0..files - 1 {
                builder
                    .append_pax_extensions([("comment", b"x".as_slice())])
                    .unwrap();
                regular(builder, &format!("package/f{index}"), b"");
            }
        });
        let stop = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap_err();
        assert_eq!(
            stop,
            ScanStop::Unbounded("tarball: too many entries".into()),
            "{stop:?}"
        );
        // A normal archive with a few extension and long-name records, as
        // the vendor packs its long paths, still verifies.
        let long = format!("package/{}/tool", "n".repeat(150));
        let archive = built(|builder| {
            builder
                .append_pax_extensions([("mtime", b"1".as_slice())])
                .unwrap();
            regular(builder, "package/bin/tool", b"tool");
            regular(builder, &long, b"long");
        });
        let hashes = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap();
        assert!(hashes[0].is_some());
    }

    #[test]
    fn tarball_scan_refuses_deep_or_long_paths() {
        let deep = format!("package/{}tool", "d/".repeat(MAX_PATH_DEPTH));
        let archive = built(|builder| {
            regular(builder, "package/bin/tool", b"tool");
            regular(builder, &deep, b"x");
        });
        let stop = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap_err();
        assert!(matches!(stop, ScanStop::Unbounded(_)), "{stop:?}");
        let long = format!("package/{}", "n".repeat(MAX_PATH_BYTES));
        let archive = built(|builder| regular(builder, &long, b"x"));
        let stop = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap_err();
        assert!(matches!(stop, ScanStop::Unbounded(_)), "{stop:?}");
    }

    #[test]
    fn tarball_scan_refuses_duplicate_and_case_folded_names() {
        for second in ["package/bin/tool", "package/BIN/Tool"] {
            let archive = built(|builder| {
                regular(builder, "package/bin/tool", b"tool");
                regular(builder, second, b"other");
            });
            let stop = tarball_hashes(&archive, "package", &wanted(), live_end()).unwrap_err();
            assert!(matches!(stop, ScanStop::Failed(_)), "{second}: {stop:?}");
        }
    }

    #[test]
    fn installed_listing_is_bounded_and_refuses_links() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        std::fs::write(root.path().join("bin/tool"), b"tool").unwrap();
        std::fs::write(root.path().join("notes.txt"), b"n").unwrap();
        assert_eq!(
            installed_files(root.path(), live_end()).unwrap(),
            vec!["bin/tool".to_owned(), "notes.txt".to_owned()]
        );
        let mut deep = root.path().to_path_buf();
        for _ in 0..MAX_PATH_DEPTH {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("f"), b"f").unwrap();
        assert_eq!(
            installed_files(root.path(), live_end()),
            Err(ListingStop::Unbounded)
        );
        #[cfg(unix)]
        {
            let linked = tempfile::tempdir().unwrap();
            std::fs::write(linked.path().join("tool"), b"tool").unwrap();
            std::os::unix::fs::symlink("tool", linked.path().join("alias")).unwrap();
            assert_eq!(
                installed_files(linked.path(), live_end()),
                Err(ListingStop::NotPlain("alias".into()))
            );
        }
    }

    #[test]
    fn evidence_bound_covers_current_muse_executable() {
        assert!(std::hint::black_box(MAX_TARBALL) >= 539_285_880);
        assert!(std::hint::black_box(MAX_TARBALL) <= 1024 * 1024 * 1024);
    }

    #[test]
    fn installed_listing_skips_only_an_empty_root_lock_file() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        std::fs::write(root.path().join("bin/tool"), b"tool").unwrap();
        // The running session's empty lock at the root is not content.
        std::fs::write(root.path().join(".in-use"), b"").unwrap();
        assert_eq!(
            installed_files(root.path(), live_end()).unwrap(),
            vec!["bin/tool".to_owned()]
        );
        // A lock file with content is listed like any file.
        std::fs::write(root.path().join(".in-use"), b"held").unwrap();
        assert_eq!(
            installed_files(root.path(), live_end()).unwrap(),
            vec![".in-use".to_owned(), "bin/tool".to_owned()]
        );
        // A nested lock file is listed too.
        std::fs::write(root.path().join(".in-use"), b"").unwrap();
        std::fs::write(root.path().join("bin/.in-use"), b"").unwrap();
        assert_eq!(
            installed_files(root.path(), live_end()).unwrap(),
            vec!["bin/.in-use".to_owned(), "bin/tool".to_owned()]
        );
        std::fs::remove_file(root.path().join("bin/.in-use")).unwrap();
        // A folder with that name hides nothing: its files are listed.
        std::fs::remove_file(root.path().join(".in-use")).unwrap();
        std::fs::create_dir(root.path().join(".in-use")).unwrap();
        std::fs::write(root.path().join(".in-use/evil"), b"evil").unwrap();
        assert_eq!(
            installed_files(root.path(), live_end()).unwrap(),
            vec![".in-use/evil".to_owned(), "bin/tool".to_owned()]
        );
        #[cfg(unix)]
        {
            let linked = tempfile::tempdir().unwrap();
            std::fs::write(linked.path().join("tool"), b"tool").unwrap();
            std::os::unix::fs::symlink("tool", linked.path().join(".in-use")).unwrap();
            assert_eq!(
                installed_files(linked.path(), live_end()),
                Err(ListingStop::NotPlain(".in-use".into()))
            );
        }
    }
}

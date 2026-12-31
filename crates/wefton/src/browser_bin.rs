//! On-demand download of chrome-headless-shell (design section 5.1, W3).
//! The binary is never bundled and never taken from the host browser. It is
//! downloaded once from the official Chrome for Testing location, checked
//! against the pinned hashes below, stored under the data dir, and checked
//! again before every launch.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Read};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Pinned Chrome for Testing version for this slice.
pub const BROWSER_VERSION: &str = "131.0.6778.204";
/// Official download location of the pinned build (Chrome for Testing).
pub const BROWSER_ZIP_URL: &str = "https://storage.googleapis.com/chrome-for-testing-public/131.0.6778.204/linux64/chrome-headless-shell-linux64.zip";
/// SHA-256 of the downloaded zip file.
pub const BROWSER_ZIP_SHA256: &str =
    "afaac86e302c4874245991a3d509d529c50ecdd447affff0cdc2b08520906c32";
/// SHA-256 of the extracted `chrome-headless-shell` program file.
pub const BROWSER_BIN_SHA256: &str =
    "3322de65fc1097b3b727a7d88ed5d88b1c46dcc4c172ae6e1de6cbacaa3b0063";

fn integrity_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message:
            "Browser binary check failed; it will not be started. / 瀏覽器程式檢查失敗，不會啟動。"
                .to_owned(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("engine_unavailable".into()),
        )]),
    }
}

fn io_error(error: impl std::fmt::Display) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: wefton_cli::ui_text::pick(
            &format!("Browser download failed: {error}"),
            &format!("瀏覽器下載失敗：{error}"),
        )
        .to_owned(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("engine_unavailable".into()),
        )]),
    }
}

/// What the person is told before the program downloads its browser:
/// the name and version, the size, where it lands, and where it comes
/// from. Both languages; the caller picks one.
pub fn download_notice(data_dir: &Path) -> (String, String) {
    let place = install_dir(data_dir).display().to_string();
    let en = format!(
        "This program needs its browser engine (chrome-headless-shell {BROWSER_VERSION}, about 90 MB to download, about 243 MB unpacked) at {place}, from {BROWSER_ZIP_URL}."
    );
    let zh = format!(
        "此程式需要其瀏覽器引擎（chrome-headless-shell {BROWSER_VERSION}，下載約 90 MB，解開約 243 MB），置於 {place}，來源 {BROWSER_ZIP_URL}。"
    );
    (en, zh)
}

/// Who answers the download question. The production caller reads
/// these from the process; tests pass them in.
pub struct DownloadAsk {
    /// This program has the built-in engine linked in.
    pub has_embedded: bool,
    /// Standard input is the person's terminal (an answer can be read).
    pub terminal: bool,
    /// The caller claims an agent identity.
    pub agent: bool,
}

fn consent_refusal(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::ApprovalRequired,
        message: wefton_cli::ui_text::pick(en, zh).to_owned(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

/// The refusal when no person can answer: an agent, or no terminal.
/// Names what the person runs instead.
fn no_person_refusal(agent: bool) -> WeftonError {
    if agent {
        consent_refusal(
            "download_consent_required",
            "Only the person can approve this download; an agent cannot answer for them. Run `wefton browser open` in a terminal to approve it.",
            "只有本人能同意此次下載；代理不能代為回答。請在終端機執行 `wefton browser open` 以示同意。",
        )
    } else {
        consent_refusal(
            "download_consent_required",
            "This download needs the person's yes. Run `wefton browser open` in a terminal to approve it.",
            "此次下載需要本人同意。請在終端機執行 `wefton browser open` 以示同意。",
        )
    }
}

/// Read one yes/no answer: `y` or `yes` in either case approves, anything
/// else (including no line at all) refuses. Bounded: one line of at most
/// 128 bytes is read.
pub fn read_consent_answer(input: &mut dyn std::io::BufRead) -> Option<bool> {
    let mut line = String::new();
    input.take(128).read_line(&mut line).ok()?;
    let answer = line.trim().to_ascii_lowercase();
    if answer.is_empty() {
        return None;
    }
    Some(matches!(answer.as_str(), "y" | "yes"))
}

/// The libraries of one `ldd` report that resolve to `not found`, in
/// report order without repeats.
pub fn parse_ldd_missing(ldd_output: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for line in ldd_output.lines() {
        let line = line.trim();
        let Some((lib, rest)) = line.split_once("=>") else {
            continue;
        };
        if rest.trim() != "not found" {
            continue;
        }
        let lib = lib.trim();
        if !lib.is_empty() && !missing.iter().any(|seen| seen == lib) {
            missing.push(lib.to_owned());
        }
    }
    missing
}

/// The Debian/Ubuntu package that carries one library the headless
/// shell needs. `None` names no known package; the message then says
/// how to find it.
pub fn library_package(lib: &str) -> Option<&'static str> {
    match lib {
        "libnss3.so" | "libnssutil3.so" => Some("libnss3"),
        "libnspr4.so" => Some("libnspr4"),
        "libasound.so.2" => Some("libasound2t64"),
        _ => None,
    }
}

/// The refusal that names missing system libraries and their packages:
/// `None` when nothing is missing.
pub fn missing_libraries_error(missing: &[String]) -> Option<WeftonError> {
    if missing.is_empty() {
        return None;
    }
    let libs = missing.join(", ");
    let mut packages: Vec<&str> = Vec::new();
    let mut unknown: Vec<&str> = Vec::new();
    for lib in missing {
        match library_package(lib) {
            Some(package) if !packages.contains(&package) => packages.push(package),
            Some(_) => {}
            None => unknown.push(lib),
        }
    }
    let mut install = if packages.is_empty() {
        String::new()
    } else {
        wefton_desktop::packages::install_line(&packages)
    };
    if packages.contains(&"libasound2t64") {
        install.push_str(" (on Debian 12 and Ubuntu 22.04, libasound2 instead of libasound2t64)");
    }
    if !unknown.is_empty() {
        if !install.is_empty() {
            install.push_str("; ");
        }
        install.push_str(&format!(
            "find the packages for {} with: apt-file search <name>",
            unknown.join(", ")
        ));
    }
    Some(WeftonError {
        code: ErrorCode::IoError,
        message: wefton_cli::ui_text::pick(
            &format!("The browser cannot start: missing system libraries: {libs}. Install them with: {install}."),
            &format!("瀏覽器無法啟動：缺少系統函式庫：{libs}。請安裝：{install}。"),
        )
        .to_owned(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("browser_libs_missing".into()),
        )]),
    })
}

/// Run `ldd` over the browser program (bounded: 10 s, 64 KiB) and name
/// its missing system libraries, if any. `None` when the program links
/// whole, when `ldd` itself is missing, or when the report cannot be
/// read: the launch then proceeds and fails on its own terms.
pub fn diagnose_missing_libraries(binary: &Path) -> Option<WeftonError> {
    diagnose_missing_libraries_with(binary, &run_ldd)
}

/// [`diagnose_missing_libraries`] with the `ldd` run answered by the
/// caller, for tests.
pub fn diagnose_missing_libraries_with(
    binary: &Path,
    run: &dyn Fn(&Path) -> Option<String>,
) -> Option<WeftonError> {
    let report = run(binary)?;
    missing_libraries_error(&parse_ldd_missing(&report))
}

fn run_ldd(binary: &Path) -> Option<String> {
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    let outcome = run_bounded(BoundedSpec {
        program: "ldd".into(),
        args: vec![binary.to_string_lossy().into_owned()],
        env: Default::default(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: std::time::Duration::from_secs(10),
        cleanup: std::time::Duration::from_secs(2),
        max_output: 65_536,
        stdout_cap: 65_536,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return None;
    }
    Some(String::from_utf8_lossy(&outcome.stdout).into_owned())
}

/// Directory that holds the pinned browser build.
pub fn install_dir(data_dir: &Path) -> PathBuf {
    data_dir
        .join("browser-bin")
        .join(format!("chrome-headless-shell-{BROWSER_VERSION}"))
}

/// Program file of the installed browser build.
pub fn binary_path(data_dir: &Path) -> PathBuf {
    install_dir(data_dir)
        .join("chrome-headless-shell-linux64")
        .join("chrome-headless-shell")
}

/// The browser program inside one space, where the launch copies it.
pub fn in_space_binary(space_root: &Path) -> PathBuf {
    space_root.join(SPACE_COPY).join(PROGRAM_IN_COPY)
}

pub fn sha256_file(path: &Path) -> Result<String, WeftonError> {
    sha256_reader(std::fs::File::open(path).map_err(io_error)?)
}

/// SHA-256 of everything `file` yields.
pub fn sha256_reader(mut file: impl Read) -> Result<String, WeftonError> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(io_error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Check one file against the pinned browser program hash. A changed byte
/// refuses the launch before the program is started (acceptance check).
pub fn verify_binary(path: &Path) -> Result<(), WeftonError> {
    let actual = sha256_file(path)?;
    if actual != BROWSER_BIN_SHA256 {
        return Err(integrity_error());
    }
    Ok(())
}

fn ensure_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Return the verified browser program, downloading it on first use.
/// The zip hash and the program hash are both checked; a mismatch at any
/// step removes the partial download and refuses with one bilingual line.
/// Nothing is downloaded without the person's yes: a build with the
/// built-in engine never reaches the download, and every other build
/// names the download and asks first.
pub fn ensure_binary(data_dir: &Path) -> Result<PathBuf, WeftonError> {
    let ask = DownloadAsk {
        has_embedded: crate::browser_embedded::embedded(),
        terminal: std::io::stdin().is_terminal(),
        agent: wefton_cli::cli_context::has_agent_identity(&crate::context_command::captured_env()),
    };
    let mut err = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
    ensure_binary_with(
        data_dir,
        &ask,
        &mut std::io::BufReader::new(std::io::stdin()),
        &mut err,
    )
}

/// [`ensure_binary`] with the download question answered by the caller:
/// the notice goes to `out`, the answer is read from `input`.
pub fn ensure_binary_with(
    data_dir: &Path,
    ask: &DownloadAsk,
    input: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
) -> Result<PathBuf, WeftonError> {
    let binary = binary_path(data_dir);
    if binary.is_file() {
        verify_binary(&binary)?;
        return Ok(binary);
    }
    // A build with the built-in engine always uses it: the download has
    // no way left, whatever asked for it.
    if ask.has_embedded {
        return Err(consent_refusal(
            "engine_unavailable",
            "This build has the browser built in; nothing is downloaded.",
            "此版本已內建瀏覽器，不需下載。",
        ));
    }
    let (en, zh) = download_notice(data_dir);
    let _ = writeln!(out, "{}", wefton_cli::ui_text::pick(&en, &zh));
    if ask.agent || !ask.terminal {
        return Err(no_person_refusal(ask.agent));
    }
    let _ = write!(
        out,
        "{}",
        wefton_cli::ui_text::pick("Download it now? [y/N] ", "現在下載嗎？[y/N] ")
    );
    let _ = out.flush();
    if !matches!(read_consent_answer(input), Some(true)) {
        return Err(consent_refusal(
            "download_declined",
            "The browser download was declined; the page was not opened.",
            "已拒絕下載瀏覽器；頁面未開啟。",
        ));
    }
    // Through the pin: a gone or replaced data folder fails before any
    // download instead of being rebuilt for the install.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let root = install_dir(data_dir);
    pin.create_below(&root)?;
    ensure_crypto_provider();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(io_error)?;
    let response = client
        .get(BROWSER_ZIP_URL)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(io_error)?;
    let zip_bytes = read_capped(response, MAX_ZIP_BYTES)?;
    if sha256_bytes(&zip_bytes) != BROWSER_ZIP_SHA256 {
        return Err(integrity_error());
    }
    // A half-written program must not stay behind.
    install_zip(&pin, &root, &binary, zip_bytes).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&root);
    })?;
    Ok(binary)
}

/// The download is about 90 MB; anything far larger is not this program.
const MAX_ZIP_BYTES: u64 = 512 * 1024 * 1024;

fn read_capped(source: impl Read, cap: u64) -> Result<Vec<u8>, WeftonError> {
    let mut bytes = Vec::new();
    source
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > cap {
        return Err(integrity_error());
    }
    Ok(bytes)
}

fn install_zip(
    pin: &wefton_storage::st_must_exist::DataDirPin,
    root: &Path,
    binary: &Path,
    zip_bytes: Vec<u8>,
) -> Result<(), WeftonError> {
    let cursor = std::io::Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(io_error)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(io_error)?;
        let Some(name) = entry.enclosed_name().map(|path| path.to_path_buf()) else {
            return Err(integrity_error());
        };
        let target = root.join(&name);
        if entry.is_dir() {
            pin.create_below(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            pin.create_below(parent)?;
        }
        let mut out = std::fs::File::create(&target).map_err(io_error)?;
        std::io::copy(&mut entry, &mut out).map_err(io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &target,
                std::fs::Permissions::from_mode(entry.unix_mode().unwrap_or(0o644)),
            );
        }
    }
    if !binary.is_file() {
        return Err(integrity_error());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(binary, std::fs::Permissions::from_mode(0o755))
            .map_err(io_error)?;
    }
    verify_binary(binary)
}

/// Copy the verified browser tree into one space, so the sandbox only
/// ever sees this space copy. Files are copied, never hard-linked: a
/// hard link would let a compromised browser rewrite the shared
/// installation for every other space. The space is guest-writable, so
/// the copy is written beneath the space root with no link followed; a
/// link planted anywhere in `browser-bin` refuses the launch. The copy
/// is checked again at launch (program hash plus the manifest written
/// at copy time).
pub fn copy_into_space(
    data_dir: &Path,
    space_root: &Path,
    control_dir: &Path,
) -> Result<PathBuf, WeftonError> {
    let source_root = install_dir(data_dir);
    let target_binary = in_space_binary(space_root);
    let space = crate::space_fs::SpaceDir::open_root(space_root).map_err(|_| integrity_error())?;
    let program = Path::new(SPACE_COPY).join(PROGRAM_IN_COPY);
    match space.kind(&program) {
        Ok(Some(crate::space_fs::EntryKind::File)) => {
            verify_space_copy(space_root, control_dir)?;
            return Ok(target_binary);
        }
        Ok(None) => {}
        // A link or anything else where the copy belongs: refused.
        Ok(Some(_)) | Err(_) => return Err(integrity_error()),
    }
    let target = space
        .dir(Path::new(SPACE_COPY), true)
        .map_err(|_| integrity_error())?;
    copy_tree(&source_root, &target)?;
    if space.kind(&program).ok().flatten() != Some(crate::space_fs::EntryKind::File) {
        return Err(integrity_error());
    }
    write_manifest(&space_root.join(SPACE_COPY), control_dir)?;
    verify_space_copy(space_root, control_dir)?;
    Ok(target_binary)
}

/// Directory of the browser copy inside a space.
const SPACE_COPY: &str = "browser-bin";
/// Program path inside the copy.
const PROGRAM_IN_COPY: &str = "chrome-headless-shell-linux64/chrome-headless-shell";

/// Copy one host directory tree file by file (no hard links, no links
/// followed on either side), keeping modes. The target is written
/// beneath its directory handle; an existing name is replaced.
pub fn copy_tree(source: &Path, target: &crate::space_fs::SpaceDir) -> Result<(), WeftonError> {
    for entry in std::fs::read_dir(source).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let from = entry.path();
        let name = PathBuf::from(entry.file_name());
        let meta = std::fs::symlink_metadata(&from).map_err(io_error)?;
        if meta.is_dir() {
            let sub = target.dir(&name, true).map_err(|_| integrity_error())?;
            copy_tree(&from, &sub)?;
        } else if meta.is_file() {
            let bytes = std::fs::read(&from).map_err(io_error)?;
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0o644;
            let written = target
                .write_replace(&name, &bytes, mode)
                .map_err(|_| integrity_error())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let file = target.open_file(&name).map_err(|_| integrity_error())?;
                file.set_permissions(std::fs::Permissions::from_mode(mode))
                    .map_err(io_error)?;
            }
            let _ = written;
        } else {
            // The installation holds only files and directories.
            return Err(integrity_error());
        }
    }
    Ok(())
}

fn manifest_path(control_dir: &Path) -> PathBuf {
    control_dir.join("browser-manifest.json")
}

fn collect_hashes(
    dir: &crate::space_fs::SpaceDir,
    prefix: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), WeftonError> {
    for (name, kind) in dir.entries().map_err(io_error)? {
        let name = PathBuf::from(name);
        match kind {
            crate::space_fs::EntryKind::Dir => {
                let sub = dir.dir(&name, false).map_err(|_| integrity_error())?;
                collect_hashes(&sub, &prefix.join(&name), out)?;
            }
            crate::space_fs::EntryKind::File => {
                let file = dir.open_file(&name).map_err(|_| integrity_error())?;
                out.insert(
                    prefix.join(&name).to_string_lossy().into_owned(),
                    sha256_reader(file)?,
                );
            }
            // A link (or anything else) inside the copy is never followed.
            crate::space_fs::EntryKind::Other => return Err(integrity_error()),
        }
    }
    Ok(())
}

/// Record the hash of every file in the space browser copy. The
/// manifest lives in the host-only control dir, so the sandboxed
/// browser cannot rewrite it to bless a tampered copy.
pub fn write_manifest(space_browser_root: &Path, control_dir: &Path) -> Result<(), WeftonError> {
    let mut hashes = BTreeMap::new();
    let root =
        crate::space_fs::SpaceDir::open_root(space_browser_root).map_err(|_| integrity_error())?;
    collect_hashes(&root, Path::new(""), &mut hashes)?;
    // The control dir belongs to a started session and must already
    // exist: pinning it fails on a gone data folder instead of rebuilding
    // the folder for the manifest.
    let pin = wefton_storage::st_must_exist::pin_data_dir(control_dir)?;
    pin.create_below(control_dir)?;
    let text = serde_json::to_string(&hashes).map_err(io_error)?;
    std::fs::write(manifest_path(control_dir), text).map_err(io_error)?;
    Ok(())
}

/// Check the space copy before launch: the program must match the
/// pinned hash and every copied file (libraries included) must match
/// the manifest recorded at copy time. Everything is read beneath the
/// space root with no link followed.
pub fn verify_space_copy(space_root: &Path, control_dir: &Path) -> Result<(), WeftonError> {
    let space = crate::space_fs::SpaceDir::open_root(space_root).map_err(|_| integrity_error())?;
    let program = space
        .open_file(&Path::new(SPACE_COPY).join(PROGRAM_IN_COPY))
        .map_err(|_| integrity_error())?;
    if sha256_reader(program)? != BROWSER_BIN_SHA256 {
        return Err(integrity_error());
    }
    if !manifest_matches(&space_root.join(SPACE_COPY), control_dir) {
        return Err(integrity_error());
    }
    Ok(())
}

/// True when every file under the space browser copy still matches the
/// manifest recorded at copy time (libraries included). A link anywhere
/// in the copy is a mismatch.
pub fn manifest_matches(space_browser_root: &Path, control_dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(manifest_path(control_dir)) else {
        return false;
    };
    let Ok(recorded) = serde_json::from_str::<BTreeMap<String, String>>(&text) else {
        return false;
    };
    let Ok(root) = crate::space_fs::SpaceDir::open_root(space_browser_root) else {
        return false;
    };
    let mut current = BTreeMap::new();
    if collect_hashes(&root, Path::new(""), &mut current).is_err() {
        return false;
    }
    current == recorded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_ensure_binary_never_recreates_a_removed_root() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(ensure_binary(&root).is_err());
        assert!(
            !root.exists(),
            "the browser install must not recreate a removed root"
        );
    }

    #[test]
    fn an_oversized_download_is_refused() {
        assert_eq!(read_capped(&b"1234"[..], 4).unwrap(), b"1234");
        assert!(read_capped(&b"12345"[..], 4).is_err());
    }

    #[test]
    fn unit_pinned_location_and_hashes_are_fixed() {
        assert_eq!(BROWSER_VERSION, "131.0.6778.204");
        assert!(BROWSER_ZIP_URL.contains(BROWSER_VERSION));
        assert!(
            BROWSER_ZIP_URL
                .starts_with("https://storage.googleapis.com/chrome-for-testing-public/")
        );
        assert_eq!(BROWSER_ZIP_SHA256.len(), 64);
        assert_eq!(BROWSER_BIN_SHA256.len(), 64);
        assert_ne!(BROWSER_ZIP_SHA256, BROWSER_BIN_SHA256);
    }

    #[test]
    fn unit_unverified_binary_is_refused() {
        // Self-check: launching an unverified binary. Any file whose bytes
        // differ from the pinned program must be refused before launch.
        let dir = std::env::temp_dir().join(format!("wefton-browser-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("chrome-headless-shell");
        std::fs::write(&fake, b"changed bytes").unwrap();
        let refused = verify_binary(&fake);
        assert!(refused.is_err());
        let message = refused.unwrap_err().message;
        assert!(message.contains("will not be started"), "{message}");
        assert!(message.contains("不會啟動"), "{message}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_space_copy_cannot_corrupt_installation() {
        // The space copy must be a copy, never a hard link: writing to
        // the copy must leave the shared installation bytes unchanged.
        let base = std::env::temp_dir().join(format!("wefton-browser-copy-{}", std::process::id()));
        let source = base.join("install");
        let target = base.join("space/browser-bin");
        std::fs::create_dir_all(source.join("libs")).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(source.join("prog"), b"program-bytes").unwrap();
        std::fs::write(source.join("libs/lib.so"), b"library-bytes").unwrap();
        copy_tree(
            &source,
            &crate::space_fs::SpaceDir::open_root(&target).unwrap(),
        )
        .unwrap();
        std::fs::write(target.join("prog"), b"corrupted").unwrap();
        std::fs::write(target.join("libs/lib.so"), b"corrupted").unwrap();
        assert_eq!(
            std::fs::read(source.join("prog")).unwrap(),
            b"program-bytes"
        );
        assert_eq!(
            std::fs::read(source.join("libs/lib.so")).unwrap(),
            b"library-bytes"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_tampered_library_breaks_manifest() {
        // Libraries beside the program are verified too: flipping one
        // library byte after the copy must fail the launch check.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-manifest-{}", std::process::id()));
        let root = base.join("browser-bin");
        let control = base.join("control");
        std::fs::create_dir_all(root.join("libs")).unwrap();
        std::fs::write(root.join("prog"), b"program-bytes").unwrap();
        std::fs::write(root.join("libs/lib.so"), b"library-bytes").unwrap();
        std::fs::create_dir_all(&control).unwrap();
        write_manifest(&root, &control).unwrap();
        assert!(manifest_matches(&root, &control));
        std::fs::write(root.join("libs/lib.so"), b"library-bytex").unwrap();
        assert!(!manifest_matches(&root, &control));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_tampered_copy_is_refused() {
        // Flip one byte in a copy of a small file: the hash must change.
        let dir =
            std::env::temp_dir().join(format!("wefton-browser-tamper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("data.bin");
        std::fs::write(&file, b"original").unwrap();
        let before = sha256_file(&file).unwrap();
        let mut bytes = std::fs::read(&file).unwrap();
        bytes[0] ^= 0x01;
        std::fs::write(&file, &bytes).unwrap();
        let after = sha256_file(&file).unwrap();
        assert_ne!(before, after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unit_space_copy_refuses_planted_links() {
        // The guest can replace `browser-bin` (or anything inside it)
        // with a link to a host directory. The host copy, hashing and
        // launch check must refuse it and never touch the link target.
        let base = std::env::temp_dir().join(format!(
            "wefton-browser-planted-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        let data = base.join("data");
        let program = binary_path(&data);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, b"program-bytes").unwrap();
        let space = base.join("space");
        let control = base.join("control");
        let outside = base.join("outside");
        std::fs::create_dir_all(&space).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, space.join("browser-bin")).unwrap();
        assert!(copy_into_space(&data, &space, &control).is_err());
        assert_eq!(
            std::fs::read_dir(&outside).unwrap().count(),
            0,
            "nothing may be written through the planted link"
        );
        // A link inside a recorded copy breaks the manifest check.
        let root = base.join("copy");
        std::fs::create_dir_all(root.join("libs")).unwrap();
        std::fs::write(root.join("libs/lib.so"), b"library-bytes").unwrap();
        std::fs::create_dir_all(&control).unwrap();
        write_manifest(&root, &control).unwrap();
        assert!(manifest_matches(&root, &control));
        std::fs::remove_file(root.join("libs/lib.so")).unwrap();
        std::fs::write(outside.join("lib.so"), b"library-bytes").unwrap();
        std::os::unix::fs::symlink(outside.join("lib.so"), root.join("libs/lib.so")).unwrap();
        assert!(!manifest_matches(&root, &control));
        let _ = std::fs::remove_dir_all(&base);
    }

    fn ask(has_embedded: bool, terminal: bool, agent: bool) -> DownloadAsk {
        DownloadAsk {
            has_embedded,
            terminal,
            agent,
        }
    }

    #[test]
    fn unit_download_notice_names_what_where_and_from_where() {
        let data = std::path::Path::new("/tmp/wefton-notice-test");
        for (text, name, size, place, from) in [
            (
                download_notice(data).0,
                "chrome-headless-shell 131.0.6778.204",
                "243 MB",
                "browser-bin/chrome-headless-shell-131.0.6778.204",
                "https://storage.googleapis.com/chrome-for-testing-public/",
            ),
            (
                download_notice(data).1,
                "chrome-headless-shell 131.0.6778.204",
                "243 MB",
                "browser-bin/chrome-headless-shell-131.0.6778.204",
                "https://storage.googleapis.com/chrome-for-testing-public/",
            ),
        ] {
            for part in [name, size, place, from] {
                assert!(text.contains(part), "notice names {part:?}: {text}");
            }
        }
    }

    #[test]
    fn unit_consent_answer_needs_an_explicit_yes() {
        for (input, expected) in [
            ("y\n", Some(true)),
            ("yes\n", Some(true)),
            ("Y\n", Some(true)),
            ("YES\n", Some(true)),
            ("  yes  \n", Some(true)),
            ("n\n", Some(false)),
            ("no\n", Some(false)),
            ("\n", None),
            ("", None),
            ("yesterday\n", Some(false)),
        ] {
            let mut reader = std::io::BufReader::new(input.as_bytes());
            assert_eq!(
                read_consent_answer(&mut reader),
                expected,
                "answer for {input:?}"
            );
        }
    }

    #[test]
    fn unit_embedded_build_never_reaches_the_download() {
        // Whatever the terminal and the answer, a build with the built-in
        // engine refuses before the notice, let alone the network.
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let mut out = Vec::new();
        let mut input = std::io::BufReader::new("y\n".as_bytes());
        let error = ensure_binary_with(&data, &ask(true, true, false), &mut input, &mut out)
            .expect_err("embedded build must not download");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::ApprovalRequired
        );
        assert!(out.is_empty(), "no notice before the refusal: {out:?}");
        assert!(
            !install_dir(&data).exists(),
            "no download directory may be created"
        );
    }

    #[test]
    fn unit_download_without_a_persons_yes_is_refused() {
        // An agent, a missing terminal, and a declined question all refuse
        // with the notice printed and no download directory created. (The
        // notice itself names the download; the refusal names the cure.)
        for (terminal, agent, input, reason) in [
            (false, false, "", "download_consent_required"),
            (true, true, "y\n", "download_consent_required"),
            (true, false, "n\n", "download_declined"),
            (true, false, "\n", "download_declined"),
        ] {
            let base = tempfile::tempdir().unwrap();
            let data = base.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            let mut out = Vec::new();
            let mut reader = std::io::BufReader::new(input.as_bytes());
            let error =
                ensure_binary_with(&data, &ask(false, terminal, agent), &mut reader, &mut out)
                    .expect_err("download without a yes must refuse");
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    reason.into()
                )),
                "reason for terminal={terminal} agent={agent} input={input:?}"
            );
            let shown = String::from_utf8_lossy(&out);
            assert!(
                shown.contains("chrome-headless-shell") && shown.contains("storage.googleapis.com"),
                "the notice is printed before the refusal: {shown}"
            );
            assert!(
                !install_dir(&data).exists(),
                "no download directory may be created"
            );
        }
    }

    #[test]
    fn unit_ldd_report_names_missing_libraries() {
        // The report a fresh Ubuntu answered with (fault 3).
        let report = "\tlinux-vdso.so.1 (0x00007ffe4a5f0000)\n\
            \tlibnss3.so => not found\n\
            \tlibnssutil3.so => not found\n\
            \tlibnspr4.so => not found\n\
            \tlibasound.so.2 => not found\n\
            \tlibdl.so.2 => /lib/x86_64-linux-gnu/libdl.so.2 (0x00007f2a1b2c0000)\n\
            \tlibpthread.so.0 => /lib/x86_64-linux-gnu/libpthread.so.0 (0x00007f2a1b2a0000)\n";
        assert_eq!(
            parse_ldd_missing(report),
            vec![
                "libnss3.so".to_owned(),
                "libnssutil3.so".to_owned(),
                "libnspr4.so".to_owned(),
                "libasound.so.2".to_owned(),
            ]
        );
        assert!(parse_ldd_missing("not a dynamic executable\n").is_empty());
        assert!(parse_ldd_missing("").is_empty());
    }

    #[test]
    fn unit_missing_libraries_name_their_packages() {
        assert_eq!(library_package("libnss3.so"), Some("libnss3"));
        assert_eq!(library_package("libnssutil3.so"), Some("libnss3"));
        assert_eq!(library_package("libnspr4.so"), Some("libnspr4"));
        assert_eq!(library_package("libasound.so.2"), Some("libasound2t64"));
        assert_eq!(library_package("libsomething.so.9"), None);
        assert!(missing_libraries_error(&[]).is_none());
        let error = missing_libraries_error(&[
            "libnss3.so".into(),
            "libnssutil3.so".into(),
            "libnspr4.so".into(),
            "libasound.so.2".into(),
        ])
        .expect("missing libraries refuse");
        for part in [
            "libnss3.so",
            "libnspr4.so",
            "libasound.so.2",
            "sudo apt update && sudo apt install libnss3 libnspr4 libasound2t64",
            "libasound2 instead of libasound2t64",
        ] {
            assert!(
                error.message.contains(part),
                "names {part:?}: {}",
                error.message
            );
        }
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "browser_libs_missing".into()
            ))
        );
        // One unknown library still names itself and how to find it.
        let error =
            missing_libraries_error(&["libsomething.so.9".into()]).expect("unknown refuses");
        assert!(
            error.message.contains("libsomething.so.9")
                && error.message.contains("apt-file search"),
            "unknown libraries name themselves: {}",
            error.message
        );
    }

    #[test]
    fn unit_diagnosis_uses_the_ldd_report() {
        let report = "\tlibnss3.so => not found\n".to_owned();
        let error =
            diagnose_missing_libraries_with(Path::new("/space/prog"), &|_| Some(report.clone()))
                .expect("the report refuses");
        assert!(error.message.contains("libnss3.so"), "{}", error.message);
        assert!(
            diagnose_missing_libraries_with(Path::new("/space/prog"), &|_| {
                Some("\tlibdl.so.2 => /lib/libdl.so.2 (0x1)\n".into())
            })
            .is_none(),
            "a whole program passes"
        );
        assert!(
            diagnose_missing_libraries_with(Path::new("/space/prog"), &|_| None).is_none(),
            "an unreadable report passes"
        );
    }

    #[test]
    fn unit_agent_refusal_says_no_agent_may_answer() {
        let error = no_person_refusal(true);
        assert!(
            error.message.contains("an agent cannot answer"),
            "agent refusal names the rule: {}",
            error.message
        );
        let error = no_person_refusal(false);
        assert!(
            error.message.contains("terminal"),
            "non-terminal refusal names the cure: {}",
            error.message
        );
    }
}

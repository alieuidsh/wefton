//! Static fetch to text.
//! Embedded in the binary: `reqwest` for the request and `htmd` (on
//! `html5ever`) for the readable part, the title and the Markdown. No
//! browser process is started at this layer.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Default reply cap: 8 KiB of text (design section 5.2).
pub const REPLY_CAP: usize = 8 * 1024;
/// Hard cap for `--max-bytes`: 32 KiB (design section 5.2).
pub const MAX_CAP: usize = 32 * 1024;

fn err(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: wefton_cli::ui_text::pick(en, zh).to_owned(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn io_err(error: impl std::fmt::Display) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: wefton_cli::ui_text::pick(
            &format!("Web fetch failed: {error}"),
            &format!("網頁抓取失敗：{error}"),
        )
        .to_owned(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("fetch_failed".into()))]),
    }
}

/// The space key that scopes browser and web state under the data dir.
/// The key is derived from the (project, actor) pair and is injective:
/// a short readable prefix is followed by a hash of the full pair, so
/// identities that differ only in separators, in the project/actor
/// split, or past any truncation point still map to different spaces.
/// It never contains a path separator.
pub fn space_key(project: Option<&str>, actor: Option<&str>) -> String {
    use sha2::Digest;
    let project = project.filter(|value| !value.trim().is_empty());
    let actor = actor.filter(|value| !value.trim().is_empty());
    if project.is_none() && actor.is_none() {
        return "default".to_owned();
    }
    let pair = format!(
        "{}\0{}",
        project.unwrap_or_default(),
        actor.unwrap_or_default()
    );
    let digest = sha2::Sha256::digest(pair.as_bytes());
    let hash: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    let readable_raw = project.or(actor).unwrap_or("space");
    let cleaned: String = readable_raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['-', '.']);
    let readable: String = trimmed.chars().take(24).collect();
    let readable = if readable.is_empty() || readable == "." || readable == ".." {
        "space".to_owned()
    } else {
        readable
    };
    format!("{readable}-{hash}")
}

/// One injective, filesystem-safe path segment for `raw`: a readable
/// prefix plus a hash of the full value, so distinct values never share
/// a directory.
pub fn safe_segment(raw: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(raw.as_bytes());
    let hash: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    let readable: String = trimmed.chars().take(24).collect();
    if readable.is_empty() {
        format!("kept-{hash}")
    } else {
        format!("{readable}-{hash}")
    }
}

/// Root of all browser and web state for one space.
pub fn space_dir(data_dir: &Path, space: &str) -> PathBuf {
    data_dir.join("browser").join(space)
}

/// True when `candidate` stays inside `root` after lexical normalisation.
/// Used to confine downloads, pages and screenshots to the space.
pub fn is_inside(root: &Path, candidate: &Path) -> bool {
    let root = normalise(root);
    let candidate = normalise(candidate);
    candidate == root || candidate.starts_with(&root)
}

fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The refusal for a space path that is a link or leaves the space.
pub fn space_escape(path: &Path) -> WeftonError {
    err(
        ErrorCode::Forbidden,
        &format!(
            "The path {} is a link or leaves the space; it was refused.",
            path.display()
        ),
        &format!("路徑 {} 是連結或超出隔離空間，已拒絕。", path.display()),
        "path_escape",
    )
}

fn space_io(path: &Path, error: std::io::Error) -> WeftonError {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        space_escape(path)
    } else {
        fetch_failed(error)
    }
}

/// Write one host-produced file (`name`) into the directory `subdir` of
/// a space, beneath the space root with no link followed at any step,
/// and return its path. A link the guest planted anywhere on the way is
/// refused; one sitting at `name` itself is replaced, never followed.
pub fn write_space_file(
    pin: &wefton_storage::st_must_exist::DataDirPin,
    space_root: &Path,
    subdir: &str,
    name: &str,
    bytes: &[u8],
) -> Result<PathBuf, WeftonError> {
    // Through the pin: a gone or replaced data folder fails instead of
    // being rebuilt for the space.
    pin.create_below(space_root)?;
    let space = crate::space_fs::SpaceDir::open_root(space_root)
        .map_err(|error| space_io(space_root, error))?;
    let dir = space
        .dir(Path::new(subdir), true)
        .map_err(|error| space_io(&space_root.join(subdir), error))?;
    dir.write_replace(Path::new(name), bytes, 0o600)
        .map_err(|error| space_io(&space_root.join(subdir).join(name), error))
}

/// The path of a `file://` address relative to `root` when the address
/// names a file strictly below it: parsed and percent-decoded first,
/// the host empty or localhost, every decoded component a plain name
/// (no separator, no dot names), at least one level below the root.
/// The file itself is not touched; the caller opens the joined path
/// with no link followed. `None` names no file below this root.
pub fn file_url_relative(root: &Path, raw: &str) -> Option<PathBuf> {
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "file"
        || parsed
            .host_str()
            .is_some_and(|host| !host.is_empty() && host != "localhost")
    {
        return None;
    }
    let root_parts: Vec<String> = root
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let segments: Vec<String> = parsed
        .path_segments()?
        .map(|segment| percent_decode(segment).and_then(|decoded| String::from_utf8(decoded).ok()))
        .collect::<Option<_>>()?;
    if segments.len() <= root_parts.len() || segments[..root_parts.len()] != root_parts[..] {
        return None;
    }
    let mut relative = PathBuf::new();
    for segment in &segments[root_parts.len()..] {
        // A decoded segment is one name: no separator, no dot names.
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains('/')
            || segment.contains('\0')
        {
            return None;
        }
        relative.push(segment);
    }
    (!relative.as_os_str().is_empty()).then_some(relative)
}

/// Rebuild a `file://` address from a checked path, keeping the query
/// and fragment the person asked for.
fn rebuild_file_url(checked: &Path, raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    let mut rebuilt = url::Url::from_file_path(checked).ok()?;
    rebuilt.set_query(parsed.query());
    rebuilt.set_fragment(parsed.fragment());
    Some(rebuilt.to_string())
}

/// Resolve a `file://` address for a browser that may only open pages
/// inside its space. The address is parsed and percent-decoded first,
/// every decoded component must be a plain name, and the file must open
/// beneath the space root with no link followed. The returned address
/// is rebuilt from the checked path, so the browser loads exactly what
/// was checked.
pub fn confined_file_url(space_root: &Path, raw: &str) -> Result<String, WeftonError> {
    let refused = || {
        err(
            ErrorCode::Forbidden,
            "Network access is disabled for this project; only space-local pages can be opened.",
            "此專案已停用網路存取，只能開啟空間內的本機頁面。",
            "network_denied",
        )
    };
    let relative = file_url_relative(space_root, raw).ok_or_else(refused)?;
    let space = crate::space_fs::SpaceDir::open_root(space_root).map_err(|_| refused())?;
    space.open_file(&relative).map_err(|_| refused())?;
    let checked = space_root.join(&relative);
    rebuild_file_url(&checked, raw).ok_or_else(refused)
}

fn percent_decode(segment: &str) -> Option<Vec<u8>> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    Some(out)
}

/// Truncate `full` to at most `cap` bytes on a UTF-8 boundary.
pub fn cap_text(full: &str, cap: usize) -> (String, bool) {
    if full.len() <= cap {
        return (full.to_owned(), false);
    }
    let mut end = cap;
    while end > 0 && !full.is_char_boundary(end) {
        end -= 1;
    }
    (full[..end].to_owned(), true)
}

/// True when the fetched text looks like a JavaScript shell that W1 cannot
/// read, so the caller should upgrade to the browser (design section 5.1).
pub fn needs_js(html: &str, text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.len() < 140 {
        return true;
    }
    let lower = html.to_ascii_lowercase();
    lower.contains("<noscript") && trimmed.len() < 600
}

fn ensure_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn fetch_failed(error: impl std::fmt::Display) -> WeftonError {
    io_err(error)
}

/// The one address check. True only for globally routable unicast
/// addresses; every literal, every resolved address, every redirect hop
/// and the browser's first address go through this function and no
/// other. Refused IPv4: 0/8, 10/8, 100.64/10 (CGNAT), 127/8, 169.254/16,
/// 172.16/12, 192.0.0/24, the three documentation nets, 192.88.99/24,
/// 192.168/16, 198.18/15, 224/4 (multicast), 240/4 and broadcast.
/// Refused IPv6: everything outside 2000::/3 (unspecified, loopback,
/// IPv4-mapped and IPv4-compatible, NAT64 64:ff9b::/96 and
/// 64:ff9b:1::/48, discard, unique-local, link-local, site-local,
/// multicast), plus 2001::/23 (Teredo and other protocol assignments),
/// 2001:db8::/32 and 3fff::/20 (documentation) and 2002::/16 (6to4),
/// so no IPv6 form can smuggle a refused IPv4 address through.
pub fn address_allowed(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(a == 0
                || a == 10
                || (a == 100 && b & 0xc0 == 64)
                || a == 127
                || (a == 169 && b == 254)
                || (a == 172 && b & 0xf0 == 16)
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 88 && c == 99)
                || (a == 192 && b == 168)
                || (a == 198 && b & 0xfe == 18)
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                || a >= 224)
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] & 0xe000 == 0x2000
                && !((s[0] == 0x2001 && s[1] < 0x0200)
                    || (s[0] == 0x2001 && s[1] == 0x0db8)
                    || s[0] == 0x2002
                    || (s[0] == 0x3fff && s[1] < 0x1000))
        }
    }
}

/// Resolve a host name to addresses with the system resolver, once.
/// A name that does not resolve yields an empty list, which the check
/// refuses: nothing is sent to an address that was not checked.
pub fn resolve_host_ips(host: &str, port: u16) -> Vec<std::net::IpAddr> {
    use std::net::ToSocketAddrs;
    (host, port)
        .to_socket_addrs()
        .map(|addrs| addrs.map(|addr| addr.ip()).collect())
        .unwrap_or_default()
}

/// One checked request target: the address, the domain name when the
/// host is a name, and every address it resolved to. The connection is
/// pinned to exactly these addresses; nothing resolves the name again.
#[derive(Clone, Debug)]
pub struct CheckedTarget {
    pub url: url::Url,
    pub domain: Option<String>,
    pub addrs: Vec<std::net::SocketAddr>,
}

fn network_denied() -> WeftonError {
    err(
        ErrorCode::Forbidden,
        "This address is blocked by the network policy.",
        "此網址已被網路政策封鎖。",
        "network_denied",
    )
}

/// Check one URL with an injected resolver: scheme, literal host and
/// every resolved address must all pass. Used for the first address
/// and for every redirect target, so no hop can reach a private service.
pub fn check_url_with_resolver(
    url: &str,
    resolver: &dyn Fn(&str, u16) -> Vec<std::net::IpAddr>,
) -> Result<CheckedTarget, WeftonError> {
    let parsed = url::Url::parse(url).map_err(|_| {
        err(
            ErrorCode::InvalidInput,
            "The address is not a valid web address.",
            "網址格式不正確。",
            "network_denied",
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(err(
            ErrorCode::Forbidden,
            "Only web addresses (http and https) can be fetched.",
            "只能抓取 http 或 https 網址。",
            "network_denied",
        ));
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    // The parsed host decides the kind: a literal address (bracketed
    // IPv6 included) is checked as it is; only a name is resolved, once.
    let (domain, ips): (Option<String>, Vec<std::net::IpAddr>) = match parsed.host() {
        Some(url::Host::Ipv4(v4)) => (None, vec![std::net::IpAddr::V4(v4)]),
        Some(url::Host::Ipv6(v6)) => (None, vec![std::net::IpAddr::V6(v6)]),
        Some(url::Host::Domain(name)) => {
            let lower = name.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty() || lower == "localhost" || lower.ends_with(".localhost") {
                return Err(network_denied());
            }
            (Some(name.to_owned()), resolver(name, port))
        }
        None => return Err(network_denied()),
    };
    if ips.is_empty() {
        return Err(err(
            ErrorCode::IoError,
            "The web address could not be resolved.",
            "無法解析此網址。",
            "fetch_failed",
        ));
    }
    if ips.iter().any(|ip| !address_allowed(*ip)) {
        return Err(network_denied());
    }
    Ok(CheckedTarget {
        url: parsed,
        domain,
        addrs: ips
            .into_iter()
            .map(|ip| std::net::SocketAddr::new(ip, port))
            .collect(),
    })
}

/// Reject non-web schemes and every address the one check refuses,
/// including names that resolve to such an address.
pub fn check_fetch_url(url: &str) -> Result<CheckedTarget, WeftonError> {
    check_url_with_resolver(url, &resolve_host_ips)
}

/// Resolve a redirect `Location` against the current address and check
/// the target exactly like a first address.
pub fn redirect_target(
    current: &url::Url,
    location: &str,
    resolver: &dyn Fn(&str, u16) -> Vec<std::net::IpAddr>,
) -> Result<CheckedTarget, WeftonError> {
    let joined = current.join(location).map_err(|_| network_denied())?;
    check_url_with_resolver(joined.as_str(), resolver)
}

/// The space subfolder that shows the person's project to the browser:
/// the launch binds the project folder here read-only, so a project
/// file opens through the space with the work the page names beside it.
pub const PROJECT_VIEW: &str = "project";

fn person_refusal(reason: &str, en: &str, zh: &str) -> WeftonError {
    err(ErrorCode::Forbidden, en, zh, reason)
}

/// The folder of one project on this machine: its recorded repository,
/// canonicalized, when it is still a folder. `None` when the project
/// names no folder or the folder is gone.
pub fn project_folder(data_dir: &Path, project: &str) -> Option<PathBuf> {
    let state = open_state_ports(data_dir).ok()?;
    let record = state.store().get("projects", project).ok()??;
    let JsonValue::String(repo) = record.fields.get("repo")? else {
        return None;
    };
    if repo.trim().is_empty() {
        return None;
    }
    let dir = std::fs::canonicalize(repo.trim()).ok()?;
    dir.is_dir().then_some(dir)
}

/// What the opened page is, judged once by the open check: a project
/// file (the only page whose launch binds the project, with its
/// masks), a page on loopback itself (the only page whose session may
/// reach private addresses), or anything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKind {
    ProjectFile,
    Loopback,
    Public,
}

/// Check one web address for a person whose project allows the full
/// network: this machine's own addresses (loopback) open beside public
/// pages, resolved once like the one check. Anything else answers with
/// why it does not. The kind rides with the address so the launch
/// grants private access to a loopback page only, from this same
/// verdict instead of a second resolution.
pub fn check_person_url(
    url: &str,
    resolver: &dyn Fn(&str, u16) -> Vec<std::net::IpAddr>,
) -> Result<(String, PageKind), WeftonError> {
    let parsed = url::Url::parse(url).map_err(|_| {
        err(
            ErrorCode::InvalidInput,
            "The address is not a valid web address.",
            "網址格式不正確。",
            "network_denied",
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(person_refusal(
            "network_denied",
            "Only web addresses and project files can be opened.",
            "只能開啟網址與專案檔案。",
        ));
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let ips: Vec<std::net::IpAddr> = match parsed.host() {
        Some(url::Host::Ipv4(v4)) => vec![std::net::IpAddr::V4(v4)],
        Some(url::Host::Ipv6(v6)) => vec![std::net::IpAddr::V6(v6)],
        Some(url::Host::Domain(name)) => {
            let lower = name.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty() {
                return Err(network_denied());
            }
            resolver(name, port)
        }
        None => return Err(network_denied()),
    };
    if ips.is_empty() {
        return Err(err(
            ErrorCode::IoError,
            "The web address could not be resolved.",
            "無法解析此網址。",
            "fetch_failed",
        ));
    }
    // This machine's own addresses open for the person; public pages
    // pass the one check as before. Anything else (a LAN address, a
    // name that answers both privates and publics) names the rule.
    // Loopback is granted only to a literal loopback address or to
    // `localhost` itself, never to a name that merely resolves to
    // loopback today: such a name may answer another address when the
    // engine looks it up again (DNS rebinding), and the loopback
    // session reaches every private address.
    let literal = matches!(
        parsed.host(),
        Some(url::Host::Ipv4(_)) | Some(url::Host::Ipv6(_))
    );
    let localhost = matches!(parsed.host(), Some(url::Host::Domain(name)) if {
        name.trim_end_matches('.').eq_ignore_ascii_case("localhost")
    });
    if ips.iter().all(|ip| ip.is_loopback()) && (literal || localhost) {
        return Ok((parsed.to_string(), PageKind::Loopback));
    }
    if ips.iter().all(|ip| address_allowed(*ip)) {
        return Ok((parsed.to_string(), PageKind::Public));
    }
    Err(person_refusal(
        "address_not_local",
        "Only public web pages and this machine's own addresses (loopback) can be opened.",
        "只能開啟公開網頁與本機自己的位址（loopback）。",
    ))
}

/// A project file for the person's browser: the file must sit below the
/// project folder, must not be protected, and must open with no link
/// followed. The returned address names the space's read-only project
/// view, which the launch binds; the browser loads exactly what was
/// checked. Each refusal names its own reason.
pub fn project_file_url(
    data_dir: &Path,
    space_root: &Path,
    project_dir: &Path,
    raw: &str,
) -> Result<String, WeftonError> {
    let relative = file_url_relative(project_dir, raw).ok_or_else(file_outside_project)?;
    project_file_url_from_relative(data_dir, space_root, project_dir, &relative, raw)
}

/// The project-file check from an already-resolved project-relative
/// path: the same protected-list refusal as the direct open, whether
/// the person named the project's folder or the space's project view
/// (what a link inside a project page carries).
fn project_file_url_from_relative(
    data_dir: &Path,
    space_root: &Path,
    project_dir: &Path,
    relative: &Path,
    raw: &str,
) -> Result<String, WeftonError> {
    let checked = project_dir.join(relative);
    if project_file_protected(data_dir, &checked)? {
        return Err(person_refusal(
            "file_protected",
            "This file is on the protected list and cannot be opened in the browser.",
            "此檔案在受保護清單上，無法在瀏覽器中開啟。",
        ));
    }
    if std::fs::symlink_metadata(&checked)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: wefton_cli::ui_text::pick(
                "This project file does not exist.",
                "此專案檔案不存在。",
            )
            .to_owned(),
            details: [("reason".into(), JsonValue::String("file_missing".into()))].into(),
        });
    }
    let project =
        crate::space_fs::SpaceDir::open_root(project_dir).map_err(|_| file_unreadable())?;
    project.open_file(relative).map_err(|_| file_unreadable())?;
    rebuild_file_url(&space_root.join(PROJECT_VIEW).join(relative), raw)
        .ok_or_else(file_outside_project)
}

/// Whether the protected list covers `path` (or anything above it):
/// the built-in catalogue plus the person's own red-list file, judged
/// against the system's user homes. Fail-closed: an unreadable list
/// refuses the file instead of allowing it.
#[cfg(target_os = "linux")]
fn project_file_protected(data_dir: &Path, path: &Path) -> Result<bool, WeftonError> {
    let inventory =
        wefton_isolation_backends::host_inventory::HostInventoryOwner::system().snapshot()?;
    let (red, _) = wefton_isolation_backends::red_list_rules::is_red_listed(
        data_dir,
        &inventory.user_homes,
        path,
    )?;
    Ok(red)
}

/// Off Linux there is no user-home inventory: judge by the catalogue and
/// the person's file alone. Home-relative entries match nothing there;
/// an unreadable list still refuses.
#[cfg(not(target_os = "linux"))]
fn project_file_protected(data_dir: &Path, path: &Path) -> Result<bool, WeftonError> {
    let (red, _) = wefton_isolation_backends::red_list_rules::is_red_listed(data_dir, &[], path)?;
    Ok(red)
}

fn file_outside_project() -> WeftonError {
    person_refusal(
        "file_outside_project",
        "This file is outside the project folder and the browser's space; only project files and space-local pages can be opened.",
        "此檔案不在專案資料夾與瀏覽器空間內；只能開啟專案檔案與空間內的本機頁面。",
    )
}

fn file_unreadable() -> WeftonError {
    person_refusal(
        "file_unreadable",
        "This project file cannot be read.",
        "此專案檔案無法讀取。",
    )
}

/// The address check for a person whose project allows the full network:
/// loopback and public web pages open, and files of the project or of
/// the space itself. A protected file stays refused; every refusal
/// names its own reason. `file_root` is the project's folder when the
/// project has one on this machine.
pub fn check_person_open_url(
    data_dir: &Path,
    space_root: &Path,
    file_root: Option<&Path>,
    url: &str,
) -> Result<(String, PageKind), WeftonError> {
    let scheme = url::Url::parse(url)
        .map(|parsed| parsed.scheme().to_owned())
        .unwrap_or_default();
    match scheme.as_str() {
        "http" | "https" => check_person_url(url, &resolve_host_ips),
        "file" => {
            if let Some(project) = file_root.filter(|root| file_url_relative(root, url).is_some()) {
                return project_file_url(data_dir, space_root, project, url)
                    .map(|address| (address, PageKind::ProjectFile));
            }
            // A link inside a project page names the space's project
            // view, not the project's folder: judge it as the project
            // file it is, with the same protected-list refusal as the
            // direct open (and the project bind it needs), instead of
            // letting the engine fail on the covered file.
            if let Some(project) = file_root
                && let Some(relative) = file_url_relative(&space_root.join(PROJECT_VIEW), url)
            {
                return project_file_url_from_relative(
                    data_dir, space_root, project, &relative, url,
                )
                .map(|address| (address, PageKind::ProjectFile));
            }
            if file_url_relative(space_root, url).is_some() {
                // A file of the space itself, not of the project: no
                // project bind, no private access.
                return confined_file_url(space_root, url)
                    .map(|address| (address, PageKind::Public));
            }
            Err(match file_root {
                Some(_) => file_outside_project(),
                None => person_refusal(
                    "file_no_project_folder",
                    "The project's folder is not on this machine, so no project file can be opened; only space-local pages can be opened.",
                    "此專案的資料夾不在本機上，無法開啟專案檔案；只能開啟空間內的本機頁面。",
                ),
            })
        }
        _ => Err({
            if url::Url::parse(url).is_err() {
                err(
                    ErrorCode::InvalidInput,
                    "The address is not a valid web address.",
                    "網址格式不正確。",
                    "network_denied",
                )
            } else {
                person_refusal(
                    "network_denied",
                    "Only web addresses and project files can be opened.",
                    "只能開啟網址與專案檔案。",
                )
            }
        }),
    }
}

/// What a web or browser request is for: a fetch without a project is
/// allowed under the address check alone; a browser without a project
/// gets policy `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyUse {
    Fetch,
    Browser,
}

fn policy_refusal(use_: PolicyUse, en: &str, zh: &str, reason: &str) -> WeftonError {
    let (en_head, zh_head) = match use_ {
        PolicyUse::Fetch => ("Cannot fetch the page", "無法抓取網頁"),
        PolicyUse::Browser => ("Cannot start the browser", "無法啟動瀏覽器"),
    };
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: wefton_cli::ui_text::pick(
            &format!("{en_head}: {en}."),
            &format!("{zh_head}：{zh}。"),
        )
        .to_owned(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

/// The network mode a web fetch or browser launch runs under, failing
/// closed. The actor is a principal (`human:<name>` or `agent:<id>`):
/// an agent's role is read by its id from the project; a human adds no
/// role restriction. A named project that is missing or unreadable, a
/// project without a policy, an agent that cannot be found or has no
/// role, and an invalid actor each refuse with the cause named. An
/// agent identity claimed only through the environment is never
/// trusted: the host has not bound it, so its role cannot be confirmed
/// and the request is refused.
pub fn resolve_network_mode(
    data_dir: &Path,
    project: Option<&str>,
    actor: Option<&str>,
    agent_claimed_by_environment: bool,
    use_: PolicyUse,
) -> Result<wefton_contracts::platform_policy_records::NetworkMode, WeftonError> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    use wefton_policy_rules::rbac::{Principal, parse_principal};
    let unknown = |en: &str, zh: &str| policy_refusal(use_, en, zh, "network_policy_unknown");
    if agent_claimed_by_environment {
        return Err(policy_refusal(
            use_,
            "the agent identity comes only from the environment and is not bound by the host, so its role cannot be confirmed",
            "代理身分只來自環境變數，未由主機綁定，無法確認其角色",
            "identity_unconfirmed",
        ));
    }
    let agent = match actor.map(str::trim).filter(|value| !value.is_empty()) {
        None => None,
        Some(actor) => match parse_principal(actor) {
            Principal::Human(_) => None,
            Principal::Agent(id) => Some(id),
            Principal::Invalid => {
                return Err(unknown(
                    "the actor is not a valid human:<name> or agent:<id>",
                    "操作者不是有效的 human:<名稱> 或 agent:<id>",
                ));
            }
        },
    };
    let Some(project) = project.map(str::trim).filter(|value| !value.is_empty()) else {
        if agent.is_some() {
            return Err(unknown(
                "an agent actor needs its project to read its role",
                "代理操作者需要指定專案才能讀取角色",
            ));
        }
        return Ok(match use_ {
            PolicyUse::Fetch => NetworkMode::Full,
            PolicyUse::Browser => NetworkMode::None,
        });
    };
    let store_unreadable = || {
        unknown(
            "the project store could not be read",
            "無法讀取專案儲存空間",
        )
    };
    let state = open_state_ports(data_dir).map_err(|_| store_unreadable())?;
    let record = state
        .store()
        .get("projects", project)
        .map_err(|_| store_unreadable())?
        .ok_or_else(|| unknown("the project was not found", "找不到專案"))?;
    let mut mode = network_mode_from_fields(&record.fields)
        .ok_or_else(|| unknown("the project has no network policy", "專案沒有網路政策"))?;
    if let Some(id) = agent {
        let role_unreadable = || unknown("the agent role could not be read", "無法讀取代理角色");
        let store = state
            .project_store(project)
            .map_err(|_| role_unreadable())?;
        let record = store
            .get("agents", &id)
            .map_err(|_| role_unreadable())?
            .ok_or_else(|| unknown("the agent was not found", "找不到代理"))?;
        let Some(JsonValue::String(role)) = record.fields.get("role") else {
            return Err(role_unreadable());
        };
        mode = crate::app_entry::current_policy::role_network(role, mode);
    }
    Ok(mode)
}

/// The browser launch mode (see [`resolve_network_mode`]).
pub fn browser_network_mode(
    data_dir: &Path,
    project: Option<&str>,
    actor: Option<&str>,
    agent_claimed_by_environment: bool,
) -> Result<wefton_contracts::platform_policy_records::NetworkMode, WeftonError> {
    resolve_network_mode(
        data_dir,
        project,
        actor,
        agent_claimed_by_environment,
        PolicyUse::Browser,
    )
}

/// Read `policy.sandbox.network` from project record fields.
pub fn network_mode_from_fields(
    fields: &std::collections::BTreeMap<String, JsonValue>,
) -> Option<wefton_contracts::platform_policy_records::NetworkMode> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    let JsonValue::Object(policy) = fields.get("policy")? else {
        return None;
    };
    let JsonValue::Object(sandbox) = policy.get("sandbox")? else {
        return None;
    };
    match sandbox.get("network") {
        Some(JsonValue::String(value)) => match value.as_str() {
            "full" => Some(NetworkMode::Full),
            "allowlist" => Some(NetworkMode::Allowlist),
            // Any other recorded value denies, as the launch policy does.
            _ => Some(NetworkMode::None),
        },
        _ => None,
    }
}

/// State ports for a data directory. Shared with the backup command in
/// the binary, which records an unverified acceptance in the store it
/// just restored.
pub fn open_state_ports(
    data_dir: &Path,
) -> Result<std::sync::Arc<dyn wefton_state_ports::store::StatePorts>, WeftonError> {
    use std::sync::Arc;
    use wefton_state_ports::filesystem::LocalFolderGuard as _;
    let guard = Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    guard.assert_local_folder(data_dir)?;
    let filesystem = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(
        data_dir,
    )?);
    let credentials = wefton_host_state::signin_store::host_credential_store(data_dir, vec![])?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir: data_dir.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    Ok(Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem.as_ref().clone()),
        Box::new(credentials),
    )))
}

/// Refuse web and browser traffic the project policy does not allow.
/// A `none` project and a dispatcher actor get no network at all; an
/// `allowlist` project fails closed until allowlist enforcement exists,
/// exactly as the sandbox launch does.
pub fn ensure_network_allowed(
    mode: Option<wefton_contracts::platform_policy_records::NetworkMode>,
) -> Result<(), WeftonError> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    match mode {
        Some(NetworkMode::None) => Err(err(
            ErrorCode::Forbidden,
            "Network access is disabled for this project.",
            "此專案已停用網路存取。",
            "network_denied",
        )),
        Some(NetworkMode::Allowlist) => Err(err(
            ErrorCode::Forbidden,
            wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_EN,
            wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_ZH,
            "network_denied",
        )),
        _ => Ok(()),
    }
}

/// Refuse browser launches the project policy does not allow. An
/// `allowlist` project fails closed with the same bilingual refusal
/// the sandbox launch uses; the mode itself was already resolved
/// fail-closed by `browser_network_mode`.
pub fn ensure_browser_allowed(
    mode: wefton_contracts::platform_policy_records::NetworkMode,
) -> Result<wefton_contracts::platform_policy_records::NetworkMode, WeftonError> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    match mode {
        NetworkMode::Allowlist => Err(err(
            ErrorCode::Forbidden,
            wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_EN,
            wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_ZH,
            "network_denied",
        )),
        mode => Ok(mode),
    }
}

/// Largest response body read into memory. Anything larger is refused,
/// never silently truncated and then presented as the complete text.
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Read at most `limit` bytes; one extra byte proves overflow and the
/// whole read is refused instead of returning a truncated body.
pub fn read_capped(mut reader: impl Read, limit: usize) -> Result<Vec<u8>, WeftonError> {
    let mut body = Vec::new();
    reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut body)
        .map_err(fetch_failed)?;
    if body.len() > limit {
        return Err(err(
            ErrorCode::InvalidInput,
            "The page is too large to fetch as text.",
            "頁面過大，無法以文字抓取。",
            "response_too_large",
        ));
    }
    Ok(body)
}

pub struct FetchedPage {
    pub url: String,
    pub title: String,
    pub markdown: String,
    pub html: String,
    pub hint_needs_js: bool,
}

/// One answer on the wire: a redirect location, or the final body.
pub struct Hop {
    pub location: Option<String>,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Send one request to a checked target. The client connects only to
/// the checked addresses (no second lookup) and never through a proxy
/// from the environment, so what was checked is what is reached.
pub fn send_pinned(target: &CheckedTarget) -> Result<Hop, WeftonError> {
    ensure_crypto_provider();
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    if let Some(domain) = &target.domain {
        builder = builder.resolve_to_addrs(domain, &target.addrs);
    }
    let client = builder.build().map_err(fetch_failed)?;
    let response = client
        .get(target.url.clone())
        .header(
            reqwest::header::ACCEPT,
            "text/markdown, text/html;q=0.9, */*;q=0.5",
        )
        .header(
            reqwest::header::USER_AGENT,
            concat!("wefton/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .map_err(fetch_failed)?;
    let location = response
        .status()
        .is_redirection()
        .then(|| {
            response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
        .flatten();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let body = if location.is_some() {
        Vec::new()
    } else {
        read_capped(response, MAX_BODY_BYTES)?
    };
    Ok(Hop {
        location,
        content_type,
        body,
    })
}

/// Fetch one page and convert it to Markdown text. `Accept: text/markdown`
/// is sent first; a Markdown reply is used as-is. Redirects are followed
/// by hand (at most five) and every target is checked and pinned like
/// the first address, so no hop can reach a refused address.
pub fn fetch_page(url: &str, raw: bool) -> Result<FetchedPage, WeftonError> {
    fetch_with(url, raw, &resolve_host_ips, &mut send_pinned)
}

/// The fetch loop over an injected resolver and sender: each hop is
/// resolved once, checked, and only then handed to `send` together with
/// the checked addresses.
pub fn fetch_with(
    url: &str,
    raw: bool,
    resolver: &dyn Fn(&str, u16) -> Vec<std::net::IpAddr>,
    send: &mut dyn FnMut(&CheckedTarget) -> Result<Hop, WeftonError>,
) -> Result<FetchedPage, WeftonError> {
    let mut current = check_url_with_resolver(url, resolver)?;
    let mut answer = None;
    for hop in 0..=5 {
        let reply = send(&current)?;
        let Some(location) = reply.location.clone() else {
            answer = Some(reply);
            break;
        };
        if hop == 5 {
            return Err(err(
                ErrorCode::InvalidInput,
                "The page redirected too many times.",
                "頁面重新導向次數過多。",
                "fetch_failed",
            ));
        }
        current = redirect_target(&current.url, &location, resolver)?;
    }
    let reply = answer.ok_or_else(|| fetch_failed("redirect loop"))?;
    let final_url = current.url.to_string();
    let content_type = reply.content_type;
    let body = reply.body;
    let text_body = String::from_utf8_lossy(&body).into_owned();
    if content_type.contains("text/markdown") || content_type.contains("text/x-markdown") {
        return Ok(FetchedPage {
            url: final_url,
            title: extract_title(&text_body),
            markdown: text_body.trim().to_owned(),
            html: String::new(),
            hint_needs_js: false,
        });
    }
    if raw {
        return Ok(FetchedPage {
            url: final_url,
            title: extract_title(&text_body),
            markdown: text_body,
            html: String::new(),
            hint_needs_js: false,
        });
    }
    let (title, markdown) = convert_html(&text_body)?;
    let hint = needs_js(&text_body, &markdown);
    Ok(FetchedPage {
        url: final_url,
        title,
        markdown,
        html: text_body,
        hint_needs_js: hint,
    })
}

/// Elements whose content is never readable text: scripts, page chrome
/// and controls.
const NOISE_TAGS: [&str; 13] = [
    "script", "style", "noscript", "template", "svg", "nav", "header", "footer", "aside", "form",
    "iframe", "button", "dialog",
];

/// Elements nested deeper than this are left out of the converted text.
const MAX_HTML_DEPTH: usize = 256;

// The tree builder can walk all open elements for each new one, before
// the converter's depth limit applies. Bound potential start tags without
// parsing the page (even markup in scripts can count against this budget).
fn within_html_budget(html: &str) -> bool {
    html.as_bytes()
        .windows(2)
        .filter(|pair| pair[0] == b'<' && pair[1].is_ascii_alphabetic())
        .nth(4096)
        .is_none()
}

/// Convert HTML to Markdown with `htmd`. The readable part is the first
/// `<article>`, else `<main>` (or `role="main"`), else `<body>`; page
/// chrome (navigation, headers, footers, forms, scripts) is skipped. When
/// that part converts to nothing, the whole document is converted.
/// Over-budget documents yield no text. Fetch reports the limit to the caller.
pub fn html_to_markdown(html: &str) -> (String, String) {
    convert_html(html).unwrap_or_default()
}

fn convert_html(html: &str) -> Result<(String, String), WeftonError> {
    if !within_html_budget(html) {
        return Err(err(
            ErrorCode::LimitExceeded,
            "Too many HTML tags to convert. Use --raw to read the source.",
            "HTML 標籤過多，無法轉換。請使用 --raw 讀取原始碼。",
            "fetch_failed",
        ));
    }
    let converter = htmd::HtmlToMarkdown::builder()
        .skip_tags(NOISE_TAGS.to_vec())
        // A hostile page must not overflow the stack of the converter.
        .options(htmd::options::Options {
            nesting_depth_limit: htmd::options::NestingDepthLimit::Omit(MAX_HTML_DEPTH),
            ..Default::default()
        })
        .build();
    let Ok(tree) = converter.html_to_tree(html) else {
        return Ok((String::new(), plain_text(html)));
    };
    let root = tree.root();
    let title = title_in(&root);
    let readable = root
        .find(|node| node.tag_name() == Some("article"))
        .or_else(|| {
            root.find(|node| {
                node.tag_name() == Some("main")
                    || node
                        .attr("role")
                        .is_some_and(|role| role.eq_ignore_ascii_case("main"))
            })
        })
        .or_else(|| root.find(|node| node.tag_name() == Some("body")));
    let converted = |node: &htmd::node::Node<'_>| {
        converter
            .convert(node)
            .ok()
            .map(|markdown| markdown.trim().to_owned())
            .filter(|markdown| !markdown.is_empty())
    };
    let markdown = readable
        .as_ref()
        .and_then(converted)
        .or_else(|| converted(&root))
        .unwrap_or_else(|| plain_text(html));
    Ok((title, markdown))
}

fn plain_text(html: &str) -> String {
    fn collect(node: &htmd::node::Node<'_>, out: &mut String, depth: usize) {
        if depth == 256 {
            return;
        }
        if node.tag_name().is_some_and(|tag| {
            tag.eq_ignore_ascii_case("script") || tag.eq_ignore_ascii_case("style")
        }) {
            return;
        }
        if let Some(text) = node.text() {
            out.push_str(&text);
            out.push(' ');
        }
        for child in node.children().iter() {
            collect(&child, out, depth + 1);
        }
    }
    let mut out = String::new();
    if let Ok(tree) = htmd::HtmlToMarkdown::new().html_to_tree(html) {
        collect(&tree.root(), &mut out, 0);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The document title, with its whitespace collapsed.
pub fn extract_title(html: &str) -> String {
    if !within_html_budget(html) {
        return String::new();
    }
    htmd::HtmlToMarkdown::new()
        .html_to_tree(html)
        .map(|tree| title_in(&tree.root()))
        .unwrap_or_default()
}

fn title_in(root: &htmd::node::Node<'_>) -> String {
    let Some(title) = root.find(|node| node.tag_name() == Some("title")) else {
        return String::new();
    };
    let text: String = title
        .children()
        .iter()
        .filter_map(|child| child.text().map(|text| text.to_string()))
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Write the full text for one fetch and return its path. The file lives in
/// the space web dir, so a later `find` can search it without re-fetching.
pub fn write_full_text(
    pin: &wefton_storage::st_must_exist::DataDirPin,
    space_root: &Path,
    text: &str,
) -> Result<PathBuf, WeftonError> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default();
    write_space_file(
        pin,
        space_root,
        "web",
        &format!("fetch-{stamp}.md"),
        text.as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_bounds_tree_building_even_when_only_reading_the_title() {
        let body = format!("<title>Title</title>{}", "<DIV>".repeat(100_000));
        let fetch = |raw, kind: &str| {
            fetch_with("https://good.example/", raw, &public_resolver, &mut |_| {
                Ok(Hop {
                    location: None,
                    content_type: kind.into(),
                    body: body.as_bytes().to_vec(),
                })
            })
        };
        let error = fetch(false, "text/html").err().expect("conversion limit");
        assert_eq!(error.code, ErrorCode::LimitExceeded);
        assert!(error.message.contains("--raw"));
        for page in [fetch(true, "text/html"), fetch(false, "text/markdown")] {
            let page = page.unwrap();
            assert!(page.title.is_empty());
            assert_eq!(page.markdown, body);
        }
    }

    #[test]
    fn deeply_nested_html_does_not_overflow_the_stack() {
        // An uncapped converter overflows at this depth (reproduced down to
        // 1500 levels); with the cap it converts in about a second.
        let depth = 2_500;
        let html = format!(
            "<html><body>top{}deep{}</body></html>",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        );
        let (_, markdown) = html_to_markdown(&html);
        assert!(markdown.contains("top"), "{markdown:?}");
    }

    #[test]
    fn fallback_omits_script_and_style_source() {
        for html in [
            "<script>secret_script()</script>",
            "<STYLE>secret_style</STYLE>",
        ] {
            let (_, text) = html_to_markdown(html);
            assert!(text.is_empty(), "{text:?}");
        }
        assert_eq!(
            plain_text("<p>visible</p><script>secret</script><style>hidden</style>"),
            "visible"
        );
    }

    #[test]
    fn unit_cap_text_respects_cap_and_boundary() {
        let (preview, truncated) = cap_text("hello world", 5);
        assert_eq!(preview, "hello");
        assert!(truncated);
        let (full, truncated) = cap_text("short", REPLY_CAP);
        assert_eq!(full, "short");
        assert!(!truncated);
    }

    #[test]
    fn unit_needs_js_flags_empty_shell() {
        assert!(needs_js("<html><body></body></html>", ""));
        assert!(needs_js(
            "<html><noscript>enable js</noscript><body>x</body></html>",
            "enable js"
        ));
        let long = "word ".repeat(60);
        assert!(!needs_js("<html><body>article</body></html>", &long));
    }

    #[test]
    fn unit_html_to_markdown_extracts_article() {
        let html = "<html><head><title>Hello Page</title></head><body>\
            <article><h1>Hello</h1><p>This is a readable paragraph with enough \
            words to be picked up as the main content of the page for the test.</p>\
            </article></body></html>";
        let (title, markdown) = html_to_markdown(html);
        assert_eq!(title, "Hello Page");
        assert!(
            markdown.contains("readable paragraph"),
            "markdown was: {markdown}"
        );
    }

    #[test]
    fn unit_html_to_markdown_skips_page_chrome() {
        // No <article>: <main> is the readable part; navigation, footer
        // and scripts never reach the text.
        let html = "<html><head><title>T</title><script>var secret = 1;</script></head><body>            <nav><a href=\"/\">Home</a> NAVLINK</nav><main><h2>Section</h2>            <p>Main body text.</p></main><footer>FOOTERTEXT</footer></body></html>";
        let (title, markdown) = html_to_markdown(html);
        assert_eq!(title, "T");
        assert!(markdown.contains("## Section"), "{markdown}");
        assert!(markdown.contains("Main body text."), "{markdown}");
        for noise in ["NAVLINK", "FOOTERTEXT", "secret"] {
            assert!(!markdown.contains(noise), "{noise} in {markdown}");
        }
        // Without any landmark the body is converted, chrome still skipped.
        let (_, markdown) =
            html_to_markdown("<body><header>HEAD</header><p>Plain page.</p></body>");
        assert_eq!(markdown, "Plain page.");
    }

    #[test]
    fn unit_extract_title() {
        assert_eq!(
            extract_title("<html><head><title>  My Title </title></head></html>"),
            "My Title"
        );
        assert_eq!(extract_title("<html><body>no title</body></html>"), "");
    }

    #[test]
    fn unit_space_key_sanitises() {
        let key = space_key(Some("my project/x"), None);
        assert!(key.starts_with("my-project-x-"), "{key}");
        assert!(!key.contains('/') && !key.contains(".."));
        let evil = space_key(Some("../evil"), None);
        assert!(!evil.contains('/') && !evil.contains(".."), "{evil}");
        assert_eq!(space_key(None, None), "default");
        assert_eq!(space_key(Some("  "), Some("")), "default");
    }

    #[test]
    fn unit_space_key_never_collides() {
        // Distinct identities must never map to one space: separator
        // variants, truncation tails and project/actor splits included.
        assert_ne!(space_key(Some("a/b"), None), space_key(Some("a-b"), None));
        assert_ne!(space_key(Some("a/b"), None), space_key(Some("a b"), None));
        let long_a = format!("{}-a", "x".repeat(70));
        let long_b = format!("{}-b", "x".repeat(70));
        assert_ne!(
            space_key(Some(&long_a), None),
            space_key(Some(&long_b), None)
        );
        assert_ne!(
            space_key(Some("proj"), Some("actor-a")),
            space_key(Some("proj"), Some("actor-b"))
        );
        assert_ne!(
            space_key(Some("proj-a"), None),
            space_key(None, Some("proj-a"))
        );
        // The key stays one safe path segment.
        let key = space_key(Some("../evil path/x"), Some("actor"));
        assert!(!key.contains('/') && !key.contains(".."));
    }

    fn public_resolver(host: &str, _port: u16) -> Vec<std::net::IpAddr> {
        match host {
            "evil.example" => vec![std::net::IpAddr::from([10, 0, 0, 5])],
            _ => vec![std::net::IpAddr::from([93, 184, 216, 34])],
        }
    }

    #[test]
    fn unit_fetch_url_policy() {
        let check = |url: &str| check_url_with_resolver(url, &public_resolver);
        assert!(check("https://example.com/page").is_ok());
        assert!(check("http://127.0.0.1/admin").is_err());
        assert!(check("http://192.168.1.5/x").is_err());
        assert!(check("http://localhost:8080/x").is_err());
        assert!(check("file:///etc/passwd").is_err());
        assert!(check("not a url").is_err());
        // A name that does not resolve is refused, never sent unchecked.
        assert!(check_url_with_resolver("https://nowhere.example/", &|_, _| Vec::new()).is_err());
    }

    #[test]
    fn unit_address_check_every_listed_literal() {
        // Every literal form the review listed, through the parsed URL.
        for url in [
            "http://[::1]:8080/",
            "http://[fe80::1]/",
            "http://[fc00::1]/",
            "http://[fd12:3456::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://[::ffff:192.168.1.1]/",
            "http://[::127.0.0.1]/",
            "http://[64:ff9b::7f00:1]/",
            "http://[64:ff9b:1::a00:1]/",
            "http://[2002:7f00:1::1]/",
            "http://[2001:0:4136:e378:8000:63bf:3fff:fdd2]/",
            "http://[2001:db8::1]/",
            "http://[ff02::1]/",
            "http://[::]/",
            "http://100.64.0.1/",
            "http://100.127.255.254/",
            "http://0.1.2.3/",
            "http://192.0.0.8/",
            "http://198.18.0.1/",
            "http://198.19.255.1/",
            "http://240.0.0.1/",
            "http://255.255.255.255/",
            "http://224.0.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://172.16.0.1/",
            "http://0x7f000001/",
            "http://2130706433/",
            "http://127.1/",
        ] {
            let refused = check_url_with_resolver(url, &public_resolver);
            assert!(refused.is_err(), "{url} must be refused");
            assert!(
                refused
                    .unwrap_err()
                    .details
                    .get("reason")
                    .is_some_and(|v| *v == JsonValue::String("network_denied".into())),
                "{url}"
            );
        }
        for ip in [
            "93.184.216.34",
            "1.1.1.1",
            "2606:4700::1111",
            "2a00:1450::1",
        ] {
            assert!(address_allowed(ip.parse().unwrap()), "{ip} is global");
        }
        // A name whose answer holds any refused address is refused.
        let mapped = |_: &str, _: u16| -> Vec<std::net::IpAddr> {
            vec![
                "93.184.216.34".parse().unwrap(),
                "::ffff:127.0.0.1".parse().unwrap(),
            ]
        };
        assert!(check_url_with_resolver("https://mixed.example/", &mapped).is_err());
    }

    #[test]
    fn unit_redirect_targets_use_the_one_check() {
        let current = url::Url::parse("https://good.example/start").unwrap();
        assert!(redirect_target(&current, "/next", &public_resolver).is_ok());
        for location in [
            "http://127.0.0.1/admin",
            "https://evil.example/x",
            "file:///etc/passwd",
            "http://[::1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://100.64.1.1/",
            "http://[64:ff9b::a00:1]/",
        ] {
            assert!(
                redirect_target(&current, location, &public_resolver).is_err(),
                "{location}"
            );
        }
    }

    #[test]
    fn unit_rebinding_resolver_is_pinned() {
        // The name answers a public address first and loopback after.
        // Each hop is resolved exactly once and the sender only ever
        // receives the addresses that passed the check.
        let calls = std::cell::Cell::new(0_u32);
        let rebinding = |_: &str, _: u16| -> Vec<std::net::IpAddr> {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                vec!["93.184.216.34".parse().unwrap()]
            } else {
                vec!["127.0.0.1".parse().unwrap()]
            }
        };
        let mut seen: Vec<CheckedTarget> = Vec::new();
        let mut send = |target: &CheckedTarget| -> Result<Hop, WeftonError> {
            seen.push(target.clone());
            Ok(Hop {
                location: Some("http://rebind.example/again".into()),
                content_type: String::new(),
                body: Vec::new(),
            })
        };
        let refused = fetch_with("http://rebind.example/", false, &rebinding, &mut send);
        assert!(refused.is_err(), "the rebound hop must be refused");
        assert_eq!(seen.len(), 1, "only the checked hop was sent");
        assert_eq!(seen[0].domain.as_deref(), Some("rebind.example"));
        assert_eq!(
            seen[0].addrs,
            vec!["93.184.216.34:80".parse::<std::net::SocketAddr>().unwrap()],
            "the connection is pinned to the checked answer"
        );
        assert_eq!(calls.get(), 2, "one lookup per hop, none at connect time");
        // A final answer returns the page of the last checked address.
        let mut send_ok = |_: &CheckedTarget| -> Result<Hop, WeftonError> {
            Ok(Hop {
                location: None,
                content_type: "text/markdown".into(),
                body: b"# Title\nbody".to_vec(),
            })
        };
        let page = fetch_with(
            "https://good.example/a",
            false,
            &public_resolver,
            &mut send_ok,
        )
        .unwrap();
        assert_eq!(page.url, "https://good.example/a");
    }

    /// A test directory removed when the test ends, on every path.
    struct Scratch(tempfile::TempDir);

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            self.0.path()
        }
    }

    fn scratch(name: &str) -> Scratch {
        Scratch(
            tempfile::Builder::new()
                .prefix(&format!("wefton-web-{name}-"))
                .tempdir()
                .unwrap(),
        )
    }

    #[cfg(unix)]
    #[test]
    fn unit_space_write_never_recreates_a_removed_root() {
        let base = scratch("gone");
        let root = base.join("data");
        std::fs::create_dir(&root).unwrap();
        let space = space_dir(&root, "space-a");
        let pin = wefton_storage::st_must_exist::pin_data_dir(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(write_space_file(&pin, &space, "web", "x.md", b"x").is_err());
        assert!(
            !root.exists(),
            "the space write must not recreate a removed root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unit_fetch_text_never_follows_planted_links() {
        // The guest can replace `web` with a link to a host directory;
        // the host write must refuse and leave the target untouched.
        let base = scratch("planted");
        let space = base.join("space");
        let outside = base.join("outside");
        std::fs::create_dir_all(&space).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, space.join("web")).unwrap();
        let pin = wefton_storage::st_must_exist::pin_data_dir(&base).unwrap();
        let refused = write_full_text(&pin, &space, "text").unwrap_err();
        assert!(
            refused
                .details
                .get("reason")
                .is_some_and(|v| *v == JsonValue::String("path_escape".into())),
            "{refused:?}"
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        // A plain directory works and the file lands inside.
        std::fs::remove_file(space.join("web")).unwrap();
        let written = write_full_text(&pin, &space, "text").unwrap();
        assert!(written.starts_with(space.join("web")), "{written:?}");
        assert_eq!(std::fs::read_to_string(&written).unwrap(), "text");
    }

    #[cfg(unix)]
    #[test]
    fn unit_dangling_link_is_refused() {
        // A dangling link inside the space is a link: it is never
        // followed, so its target outside the space is never created.
        let base = scratch("dangling");
        let space = base.join("space");
        std::fs::create_dir_all(space.join("shots")).unwrap();
        std::os::unix::fs::symlink(base.join("created-outside"), space.join("downloads")).unwrap();
        let pin = wefton_storage::st_must_exist::pin_data_dir(&base).unwrap();
        assert!(write_space_file(&pin, &space, "downloads", "x.bin", b"x").is_err());
        assert!(!base.join("created-outside").exists());
        // At the final name a dangling link is replaced, not followed.
        std::os::unix::fs::symlink(base.join("also-outside"), space.join("shots/a.jpg")).unwrap();
        write_space_file(&pin, &space, "shots", "a.jpg", b"jpeg").unwrap();
        assert!(!base.join("also-outside").exists());
        assert!(
            !std::fs::symlink_metadata(space.join("shots/a.jpg"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn unit_file_url_confinement() {
        let base = scratch("fileurl");
        let space = base.join("data/browser/default");
        std::fs::create_dir_all(space.join("pages")).unwrap();
        std::fs::write(space.join("pages/my page.html"), "ok").unwrap();
        std::fs::write(base.join("secret.html"), "host").unwrap();
        std::os::unix::fs::symlink(base.join("secret.html"), space.join("link.html")).unwrap();
        std::os::unix::fs::symlink(base.join("none.html"), space.join("dangling.html")).unwrap();
        let root = space.display().to_string();
        let ok =
            confined_file_url(&space, &format!("file://{root}/pages/my%20page.html#part")).unwrap();
        assert!(ok.ends_with("/pages/my%20page.html#part"), "{ok}");
        for bad in [
            format!("file://{root}/%2e%2e/%2e%2e/%2e%2e/secret.html"),
            format!("file://{root}/..%2f..%2f..%2fsecret.html"),
            format!("file://{root}/pages%2f..%2f..%2f..%2f..%2fsecret.html"),
            format!("file://{root}/link.html"),
            format!("file://{root}/dangling.html"),
            format!("file://{root}/missing.html"),
            format!("file://{root}"),
            format!("file://otherhost{root}/pages/my%20page.html"),
            format!("file://{}/secret.html", base.display()),
            "file:///etc/passwd".to_owned(),
            "https://example.com/".to_owned(),
        ] {
            assert!(confined_file_url(&space, &bad).is_err(), "{bad}");
        }
    }

    fn seed(data: &Path, project: &str, network: Option<&str>, agents: &[(&str, &str)]) {
        use wefton_state_ports::store::InsertRecord;
        let state = open_state_ports(data).unwrap();
        let mut fields = BTreeMap::from([("name".into(), JsonValue::String(project.into()))]);
        if let Some(network) = network {
            fields.insert(
                "policy".into(),
                JsonValue::Object(BTreeMap::from([(
                    "sandbox".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "network".into(),
                        JsonValue::String(network.into()),
                    )])),
                )])),
            );
        }
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields,
                },
            )
            .unwrap();
        for (id, role) in agents {
            state
                .project_store(project)
                .unwrap()
                .insert(
                    "agents",
                    &InsertRecord {
                        id: (*id).into(),
                        fields: BTreeMap::from([(
                            "role".into(),
                            JsonValue::String((*role).into()),
                        )]),
                    },
                )
                .unwrap();
        }
    }

    #[test]
    fn unit_policy_parses_principals() {
        use wefton_contracts::platform_policy_records::NetworkMode;
        let data = scratch("policy");
        seed(
            &data,
            "project_0000000000000000000000000000f001",
            Some("full"),
            &[
                ("agent_0000000000000000000000000000d001", "dispatcher"),
                ("agent_0000000000000000000000000000a001", "worker"),
            ],
        );
        seed(
            &data,
            "project_0000000000000000000000000000e001",
            Some("none"),
            &[],
        );
        seed(&data, "project_0000000000000000000000000000b001", None, &[]);
        let mode = |project: Option<&str>, actor: Option<&str>, env: bool, use_| {
            resolve_network_mode(&data, project, actor, env, use_)
        };
        let reason = |result: Result<NetworkMode, WeftonError>| {
            result
                .unwrap_err()
                .details
                .get("reason")
                .cloned()
                .unwrap_or(JsonValue::Null)
        };
        let fetch = PolicyUse::Fetch;
        // Agents are looked up by the id inside the principal.
        assert_eq!(
            mode(
                Some("project_0000000000000000000000000000f001"),
                Some("agent:agent_0000000000000000000000000000d001"),
                false,
                fetch
            )
            .unwrap(),
            NetworkMode::None
        );
        assert_eq!(
            mode(
                Some("project_0000000000000000000000000000f001"),
                Some("agent:agent_0000000000000000000000000000a001"),
                false,
                fetch
            )
            .unwrap(),
            NetworkMode::Full
        );
        // A human adds no role restriction and is not locked out.
        assert_eq!(
            mode(
                Some("project_0000000000000000000000000000f001"),
                Some("human:alice"),
                false,
                PolicyUse::Browser
            )
            .unwrap(),
            NetworkMode::Full
        );
        assert_eq!(
            mode(
                Some("project_0000000000000000000000000000e001"),
                Some("human:alice"),
                false,
                fetch
            )
            .unwrap(),
            NetworkMode::None
        );
        // Every unknown refuses, for fetch exactly as for the browser.
        let unknown = JsonValue::String("network_policy_unknown".into());
        for use_ in [PolicyUse::Fetch, PolicyUse::Browser] {
            assert_eq!(reason(mode(Some("no-such"), None, false, use_)), unknown);
            assert_eq!(
                reason(mode(
                    Some("project_0000000000000000000000000000b001"),
                    None,
                    false,
                    use_
                )),
                unknown
            );
            assert_eq!(
                reason(mode(
                    Some("project_0000000000000000000000000000f001"),
                    Some("agent:agent_00000000000000000000000000000099"),
                    false,
                    use_
                )),
                unknown
            );
            assert_eq!(
                reason(mode(
                    Some("project_0000000000000000000000000000f001"),
                    Some("agent_0000000000000000000000000000d001"),
                    false,
                    use_
                )),
                unknown,
                "a bare id is not a principal"
            );
            assert_eq!(
                reason(mode(
                    None,
                    Some("agent:agent_0000000000000000000000000000d001"),
                    false,
                    use_
                )),
                unknown
            );
            assert_eq!(
                reason(mode(
                    Some("project_0000000000000000000000000000f001"),
                    None,
                    true,
                    use_
                )),
                JsonValue::String("identity_unconfirmed".into())
            );
        }
        let unreadable_dir = scratch("policy-unreadable");
        let unreadable = unreadable_dir.join("not-a-dir");
        std::fs::write(&unreadable, b"file").unwrap();
        assert_eq!(reason(mode_at(&unreadable)), unknown);
        // No project: fetch keeps the address check only, the browser gets none.
        assert_eq!(mode(None, None, false, fetch).unwrap(), NetworkMode::Full);
        assert_eq!(
            mode(None, Some("human:bob"), false, PolicyUse::Browser).unwrap(),
            NetworkMode::None
        );
    }

    fn mode_at(
        data: &Path,
    ) -> Result<wefton_contracts::platform_policy_records::NetworkMode, WeftonError> {
        resolve_network_mode(
            data,
            Some("project_0000000000000000000000000000f001"),
            None,
            false,
            PolicyUse::Fetch,
        )
    }

    #[test]
    fn unit_network_policy_modes() {
        use wefton_contracts::platform_policy_records::NetworkMode;
        assert!(ensure_network_allowed(None).is_ok());
        assert!(ensure_network_allowed(Some(NetworkMode::Full)).is_ok());
        let none = ensure_network_allowed(Some(NetworkMode::None)).unwrap_err();
        assert_eq!(
            none.details.get("reason"),
            Some(&JsonValue::String("network_denied".into()))
        );
        assert!(ensure_network_allowed(Some(NetworkMode::Allowlist)).is_err());
        let fields: std::collections::BTreeMap<String, JsonValue> = BTreeMap::from([(
            "policy".into(),
            JsonValue::Object(BTreeMap::from([(
                "sandbox".into(),
                JsonValue::Object(BTreeMap::from([(
                    "network".into(),
                    JsonValue::String("none".into()),
                )])),
            )])),
        )]);
        assert_eq!(network_mode_from_fields(&fields), Some(NetworkMode::None));
    }

    #[test]
    fn unit_read_capped_refuses_overflow() {
        let small = read_capped(std::io::Cursor::new(vec![b'x'; 16]), 16).unwrap();
        assert_eq!(small.len(), 16);
        let error = read_capped(std::io::Cursor::new(vec![b'x'; 17]), 16).unwrap_err();
        assert!(
            error
                .details
                .get("reason")
                .is_some_and(|v| *v == JsonValue::String("response_too_large".into())),
            "{error:?}"
        );
    }

    #[test]
    fn unit_profiles_do_not_leak_between_spaces() {
        // Self-check: profile leaks between spaces. Two spaces must resolve
        // to different profile dirs, and neither may sit inside the other.
        let data = Path::new("/tmp/wefton-data");
        let a = space_dir(data, &space_key(Some("project-a"), None)).join("profile");
        let b = space_dir(data, &space_key(Some("project-b"), None)).join("profile");
        assert_ne!(a, b);
        assert!(!a.starts_with(&b) && !b.starts_with(&a));
    }

    #[test]
    #[allow(unsafe_code)]
    fn unit_send_is_pinned_and_never_proxied() {
        // The connection goes to the checked address (the name itself
        // never resolves) and never through a proxy named in the
        // environment, even when one is set.
        use std::io::{Read as _, Write as _};
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        for key in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            // SAFETY: test-only environment change before any client is built.
            unsafe { std::env::set_var(key, &proxy_url) };
        }
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server_addr = server.local_addr().unwrap();
        let serving = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/markdown\r\nContent-Length: 6\r\nConnection: close\r\n\r\nPINNED")
                .unwrap();
        });
        let target = CheckedTarget {
            url: url::Url::parse(&format!("http://pinned.invalid:{}/", server_addr.port()))
                .unwrap(),
            domain: Some("pinned.invalid".into()),
            addrs: vec![server_addr],
        };
        let hop = send_pinned(&target).unwrap();
        serving.join().unwrap();
        assert_eq!(hop.body, b"PINNED");
        assert!(proxy.accept().is_err(), "the proxy must receive nothing");
        for key in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            // SAFETY: test-only environment change.
            unsafe { std::env::remove_var(key) };
        }
    }

    fn person_resolver(name: &str, _port: u16) -> Vec<std::net::IpAddr> {
        // A resolver the test owns: no host lookup, no network.
        use std::net::IpAddr;
        match name {
            "loopback.test" => vec!["127.0.0.1".parse().unwrap()],
            "localhost" => vec!["::1".parse().unwrap()],
            "public.test" => vec!["93.184.216.34".parse().unwrap()],
            "lan.test" => vec!["192.168.1.5".parse().unwrap()],
            "mixed.test" => vec![
                "127.0.0.1".parse::<IpAddr>().unwrap(),
                "93.184.216.34".parse().unwrap(),
            ],
            _ => vec![],
        }
    }

    #[test]
    fn unit_person_url_opens_loopback_and_public() {
        for (url, kind) in [
            ("http://127.0.0.1:8765/page.html", PageKind::Loopback),
            ("http://127.0.0.2:9/", PageKind::Loopback),
            ("http://[::1]:8080/", PageKind::Loopback),
            ("http://localhost:3000/", PageKind::Loopback),
            ("http://LOCALHOST:3000/", PageKind::Loopback),
            ("http://public.test/", PageKind::Public),
            ("https://public.test:443/x", PageKind::Public),
        ] {
            assert_eq!(
                check_person_url(url, &person_resolver).map(|(_, kind)| kind),
                Ok(kind),
                "{url} opens for the person"
            );
        }
    }

    #[test]
    fn unit_person_url_loopback_only_for_literal_and_localhost() {
        // A name that merely resolves to loopback today is refused: it
        // may answer another address when the engine looks it up again,
        // and the loopback session reaches every private address. Only
        // a literal loopback address or `localhost` itself opens as
        // loopback.
        for url in [
            "http://loopback.test:8000/",
            "http://loopback.test/",
            "http://mixed.test/",
        ] {
            let error =
                check_person_url(url, &person_resolver).expect_err(&format!("{url} is refused"));
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("address_not_local".into())),
                "{url} names the rule"
            );
            assert!(
                error.message.contains("loopback"),
                "the refusal names the rule: {}",
                error.message
            );
        }
    }

    #[test]
    fn unit_open_url_kinds_project_file_and_space_file() {
        // A project file is a page of the project (bound with its
        // masks); a file of the space itself is not (no bind, no
        // private access).
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let repo = base.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        let space = space_dir(&data, "space-a");
        std::fs::create_dir_all(space.join("project")).unwrap();
        std::fs::write(space.join("saved.html"), "<title>saved</title>").unwrap();
        let (_, kind) = check_person_open_url(
            &data,
            &space,
            Some(repo.as_path()),
            &format!("file://{}/page.html", repo.display()),
        )
        .expect("project file opens");
        assert_eq!(kind, PageKind::ProjectFile);
        let (_, kind) = check_person_open_url(
            &data,
            &space,
            Some(repo.as_path()),
            &format!("file://{}/saved.html", space.display()),
        )
        .expect("space file opens");
        assert_eq!(kind, PageKind::Public);
    }

    #[test]
    fn unit_open_url_project_file_with_a_space_opens() {
        // A person names the file as the shell shows it, raw space and
        // all; the checked address carries it percent-encoded.
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let repo = base.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("my page.html"), "<title>spaced</title>").unwrap();
        let space = space_dir(&data, "space-a");
        std::fs::create_dir_all(space.join("project")).unwrap();
        let (address, kind) = check_person_open_url(
            &data,
            &space,
            Some(repo.as_path()),
            &format!("file://{}/my page.html", repo.display()),
        )
        .expect("a spaced name opens as typed");
        assert_eq!(kind, PageKind::ProjectFile);
        assert!(
            address.contains("my%20page.html"),
            "the engine gets it encoded: {address}"
        );
    }

    #[test]
    fn unit_person_url_refuses_private_and_mixed() {
        for (url, reason) in [
            ("http://192.168.1.1/", "address_not_local"),
            ("http://10.0.0.9:8080/", "address_not_local"),
            ("http://lan.test/", "address_not_local"),
            ("http://mixed.test/", "address_not_local"),
            ("http://unresolvable.test/", "fetch_failed"),
            ("gopher://public.test/", "network_denied"),
            ("http://[::1", "network_denied"),
        ] {
            let error =
                check_person_url(url, &person_resolver).expect_err(&format!("{url} is refused"));
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into())),
                "{url} names {reason}"
            );
        }
        let error = check_person_url("http://lan.test/", &person_resolver).unwrap_err();
        assert!(
            error.message.contains("loopback"),
            "the LAN refusal names the rule: {}",
            error.message
        );
    }

    #[test]
    #[cfg(unix)]
    fn unit_file_url_relative_names_files_below_the_root_only() {
        let root = Path::new("/home/tester/projects/shop");
        assert_eq!(
            file_url_relative(root, "file:///home/tester/projects/shop/page.html"),
            Some(PathBuf::from("page.html"))
        );
        assert_eq!(
            file_url_relative(root, "file:///home/tester/projects/shop/a/b.html"),
            Some(
                [PathBuf::from("a"), PathBuf::from("b.html")]
                    .iter()
                    .collect()
            )
        );
        // A dot segment that normalizes inside still names an inside file.
        assert_eq!(
            file_url_relative(root, "file:///home/tester/projects/shop/./page.html"),
            Some(PathBuf::from("page.html"))
        );
        for raw in [
            "file:///home/tester/projects/shop",
            "file:///home/tester/projects/shop/",
            "file:///home/tester/projects/other/page.html",
            "file:///home/tester/projects/shop/../other/page.html",
            // An encoded separator is refused after decoding.
            "file:///home/tester/projects/shop/a%2Fb.html",
            "file:///etc/hostname",
            "file://remote/home/tester/projects/shop/page.html",
            "https://example.com/",
            "not a url at all",
        ] {
            assert_eq!(file_url_relative(root, raw), None, "{raw} is not below");
        }
    }

    #[test]
    #[cfg(unix)]
    fn unit_project_file_url_maps_into_the_space_view() {
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let repo = base.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        std::fs::write(repo.join("docs/guide.html"), "<title>guide</title>").unwrap();
        let space = space_dir(&data, "space-a");
        std::fs::create_dir_all(&space).unwrap();
        let mapped = project_file_url(
            &data,
            &space,
            &repo,
            &format!("file://{}/docs/guide.html?x=1#top", repo.display()),
        )
        .expect("project file maps");
        assert!(
            mapped.starts_with(&format!(
                "file://{}/project/docs/guide.html",
                space.display()
            )),
            "mapped into the project view: {mapped}"
        );
        assert!(
            mapped.contains("x=1") && mapped.contains("#top"),
            "{mapped}"
        );
        // Outside the project: the true reason, not the network.
        let error = project_file_url(
            &data,
            &space,
            &repo,
            &format!("file://{}/page.html", data.display()),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("file_outside_project".into()))
        );
        // Missing below the project: missing, not outside.
        let error = project_file_url(
            &data,
            &space,
            &repo,
            &format!("file://{}/gone.html", repo.display()),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("file_missing".into()))
        );
    }

    #[test]
    #[cfg(unix)]
    fn unit_project_file_url_refuses_protected_files() {
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let repo = base.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        std::fs::write(repo.join("secret.txt"), "do not show").unwrap();
        // The person's own red-list file protects one project file.
        std::fs::write(
            data.join("red-list.txt"),
            format!("{}/secret.txt\n", repo.display()),
        )
        .unwrap();
        let space = space_dir(&data, "space-a");
        std::fs::create_dir_all(&space).unwrap();
        project_file_url(
            &data,
            &space,
            &repo,
            &format!("file://{}/page.html", repo.display()),
        )
        .expect("unlisted project file opens");
        let error = project_file_url(
            &data,
            &space,
            &repo,
            &format!("file://{}/secret.txt", repo.display()),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("file_protected".into()))
        );
        assert!(
            error.message.contains("protected"),
            "the refusal names protection: {}",
            error.message
        );
    }

    #[test]
    fn unit_open_url_project_view_link_refuses_protected_files() {
        // A link inside a project page names the space's project view
        // (`file://<space>/project/secret.txt`): opening it refuses
        // with the same protected-list words as the direct open of
        // `file://<repo>/secret.txt`, instead of reaching the engine
        // and failing on the covered file there.
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        let repo = base.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        std::fs::write(repo.join("secret.txt"), "do not show").unwrap();
        std::fs::write(
            data.join("red-list.txt"),
            format!("{}/secret.txt\n", repo.display()),
        )
        .unwrap();
        let space = space_dir(&data, "space-a");
        std::fs::create_dir_all(space.join("project")).unwrap();
        let view = space.join("project");
        let error = check_person_open_url(
            &data,
            &space,
            Some(repo.as_path()),
            &format!("file://{}/secret.txt", view.display()),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("file_protected".into())),
            "a link to a protected file names the list"
        );
        assert!(
            error.message.contains("protected list"),
            "the refusal names protection: {}",
            error.message
        );
        // The same link to a plain page opens as a project file, with
        // the project bind it needs.
        let (_, kind) = check_person_open_url(
            &data,
            &space,
            Some(repo.as_path()),
            &format!("file://{}/page.html", view.display()),
        )
        .expect("a link to a plain page opens");
        assert_eq!(kind, PageKind::ProjectFile);
    }
}

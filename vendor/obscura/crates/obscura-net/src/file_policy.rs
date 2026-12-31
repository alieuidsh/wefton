//! One answer to "may this document load this address" for every way a
//! page can load a local file (wefton patch 06: a web page never reads a
//! file).
//!
//! THE rule is
//! [`top_page_static_file_load_allowed`], which every loader of page
//! content asks — scripts, modules, style sheets, images, fonts,
//! frames, workers, fetch. A `file:` address loads only when ALL of
//! this holds: the TOP document is a local page in the work folder
//! and the loading document is that top document itself (a frame
//! loads no `file:` address at all); whoever names the address — the
//! page's own text, a module, a style sheet through `@import`, a style
//! sheet through `url()` for a font or an image, a font or image named
//! in an attribute — is itself the local page or a local file; it was
//! reached without a redirect; and the kind and the ending fit, as in
//! the earlier shape.
//!
//! Navigation the CLIENT drives (CDP `Page.navigate`, `browser open`) is
//! not a page loading something: it is allowed for targets below the work
//! folder through [`client_may_open`], whatever the current page is. A
//! page-driven navigation to a `file:` target keeps the older document
//! check ([`document_may_load`]): only a `file:` document in the work
//! folder steps to a target below it. A `data:` document has the rights
//! of the document that made it at that navigation gate only: the caller
//! passes that document's URL, and without a known maker there are no
//! rights. A `blob:` document cannot arise — navigation, fetch and the
//! module loader all refuse the scheme — so one at any gate is refused.
//!
//! [`read_confined_file`] is the second wall: the target is opened once,
//! by descriptor, below the work folder (`O_NOFOLLOW`, no
//! links out, the open descriptor is verified and read — the path is
//! never used twice), whoever asks.
//!
//! Every error from this module is sanitized: no paths, no content. The
//! texts reach pages (import and fetch rejections), and a path is already
//! a leak.

use std::path::{Component, Path, PathBuf};

/// The work folder, named by the turn supervisor or the CLI that started
/// this worker. Unset outside a turn: `/work`, then the current folder.
pub const WORK_FOLDER_ENV: &str = "WEFTON_WORK_FOLDER";

/// Sanitized failures: fixed texts, no paths, no content, ever.
pub const FILE_LOAD_REFUSED: &str = "file load refused";
pub const FILE_READ_FAILED: &str = "file read failed";
pub const FILE_TOO_LARGE: &str = "file read failed: too large";

/// One sentence for anything a script inserts while a local page runs
/// that names a `file:` address: a tag, or a dynamic
/// `import()`. The page already names the address, so the fixed text
/// leaks nothing. (The same sentence is the page's `error`-element
/// note for an inserted `<script src>` or `<link href>`; nothing of
/// the file's text goes anywhere by any of these ways.)
pub const DYN_FILE_LOAD_REFUSED: &str = "a local file cannot be loaded by a script of a local page; put the tag into the page or open the page through a local web server";

/// A frame with an address inside a local page is refused with this
/// one sentence:
/// the page already names the address, so repeating it leaks nothing.
pub fn web_frame_in_file_refused(url: &str) -> String {
    format!("open the address itself with `wefton browser open {url}`")
}

/// Whether `document_url` is a local page: a `file:` document in the
/// work folder. Only such documents load work-folder files
/// for display, and none of them ever contains a frame with an address
/// (neither `http(s)` nor `file:`).
pub fn document_is_local_file(document_url: &str) -> bool {
    let Ok(document) = url::Url::parse(document_url.trim()) else {
        return false;
    };
    if !document.scheme().eq_ignore_ascii_case("file") || !is_local_file_url(&document) {
        return false;
    }
    let Ok(path) = document.to_file_path() else {
        return false;
    };
    path_within(&work_folder(), &path)
}

/// The folder whose files the browser may open.
pub fn work_folder() -> PathBuf {
    if let Some(dir) = std::env::var_os(WORK_FOLDER_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    let work = Path::new("/work");
    if work.is_dir() {
        return work.to_owned();
    }
    std::env::current_dir().unwrap_or_default()
}

/// Lexical containment: `path` names something at or below `root` once
/// `.` is dropped and `..` is resolved without touching the disk. A `..`
/// that would climb past the root refuses, as does any uncleanable path.
fn path_within(root: &Path, path: &Path) -> bool {
    fn clean(path: &Path) -> Option<PathBuf> {
        let mut out = PathBuf::new();
        for part in path.components() {
            match part {
                Component::Prefix(prefix) => out.push(prefix.as_os_str()),
                Component::RootDir => out.push(Component::RootDir.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => {
                    if !out.pop() {
                        return None;
                    }
                }
                Component::Normal(name) => out.push(name),
            }
        }
        Some(out)
    }
    match (clean(root), clean(path)) {
        (Some(root), Some(path)) => path.starts_with(&root),
        _ => false,
    }
}

/// Whether a `file:` URL names a local path at all: no host, or localhost
/// at most. Anything else is not a local file read.
fn is_local_file_url(url: &url::Url) -> bool {
    url.host_str()
        .is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost"))
}

/// The kind of a page-driven `file:` load the one rule judges
/// `Fetch` and `Worker` answers land in the page's own
/// JavaScript realm, and a `Frame` document hands its body to the parent
/// through `contentDocument`, so those three never load a `file:`
/// address; the other four follow the four conditions below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileLoadKind {
    Script,
    Module,
    Stylesheet,
    Image,
    Font,
    Frame,
    Worker,
    Fetch,
}

/// THE rule: may the
/// loading document fetch `resource_url` as `kind`? A `file:` address
/// loads only when ALL of this holds:
///
/// 1. the TOP document is a local page in the work folder, and the
///    loading document is that top document itself: a frame of it —
///    srcdoc, about:blank, blob: or data: — loads no `file:` address
///    at all;
/// 2. whoever names the address is itself the local page or a local
///    file: the page's own text (the importer is the top document
///    itself), a module, a style sheet through `@import`, a style
///    sheet through `url()` for a font or an image, or a font or image
///    named in an attribute. The importer is one argument, always
///    filled; a caller that does not know it passes `""` and is
///    refused. An importer from http(s), data: or blob: is refused; a
///    dynamic import never reaches this gate — the module loader
///    refuses it first;
/// 3. it was reached WITHOUT a redirect (`via_redirect` is false — a
///    redirect into `file:` is refused always, for every kind, every
///    transport and every document);
/// 4. the kind and the ending fit, as before: a script or module
///    ends in `.js`, `.mjs` or `.cjs`, a style sheet in `.css`
///    (images and fonts pass here; their first bytes are judged after
///    the read, as before).
///
/// Anything but a `file:` target is not this gate's business and passes.
/// `Frame`, `Worker` and `Fetch` loads never pass. Unparseable URLs never
/// load. Every loader of page content asks this one function; the net
/// reader and the navigation gates keep their older checks below as the
/// second wall.
pub fn top_page_static_file_load_allowed(
    top_document_url: &str,
    loading_document_url: &str,
    importer_url: &str,
    resource_url: &str,
    via_redirect: bool,
    kind: FileLoadKind,
) -> bool {
    let Ok(target) = url::Url::parse(resource_url.trim()) else {
        return false;
    };
    if !target.scheme().eq_ignore_ascii_case("file") {
        return true;
    }
    if via_redirect {
        return false;
    }
    if matches!(
        kind,
        FileLoadKind::Frame | FileLoadKind::Worker | FileLoadKind::Fetch
    ) {
        return false;
    }
    if !document_is_local_file(top_document_url) {
        return false;
    }
    let (Ok(top), Ok(loading)) = (
        url::Url::parse(top_document_url.trim()),
        url::Url::parse(loading_document_url.trim()),
    ) else {
        return false;
    };
    if top != loading {
        return false;
    }
    // The importer counts for every kind, not only for
    // modules — whoever names the address must itself be the local
    // page or a local file, else refused. Unknown (`""`) is refused.
    if !document_is_local_file(importer_url) {
        return false;
    }
    if !is_local_file_url(&target) {
        return false;
    }
    let Ok(target_path) = target.to_file_path() else {
        return false;
    };
    if !path_within(&work_folder(), &target_path) {
        return false;
    }
    match kind {
        FileLoadKind::Script | FileLoadKind::Module => script_path_ok(&target_path),
        FileLoadKind::Stylesheet => stylesheet_path_ok(&target_path),
        FileLoadKind::Image | FileLoadKind::Font => true,
        FileLoadKind::Frame | FileLoadKind::Worker | FileLoadKind::Fetch => false,
    }
}

/// A script-written or foreign CSS source has no file importer. In a
/// local document even a relative reference may name a file. Require a
/// known web/data scheme in that case, including after CSS substitution.
/// Allowed sources still go through the ordinary kind and path gates.
pub fn paint_source_allowed(authored: bool, address: &str) -> bool {
    authored || url::Url::parse(address.trim())
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "data"))
}

/// The older document check, kept for page-driven NAVIGATION only
/// (every content loader asks
/// [`top_page_static_file_load_allowed`] instead). Anything but a `file:`
/// target is not this gate's business and passes; a `file:` target needs
/// a `file:` document in the work folder and a target below the work
/// folder. Unparseable URLs never load.
pub fn document_may_load(document_url: &str, resource_url: &str) -> bool {
    let Ok(target) = url::Url::parse(resource_url.trim()) else {
        return false;
    };
    if !target.scheme().eq_ignore_ascii_case("file") {
        return true;
    }
    if !is_local_file_url(&target) {
        return false;
    }
    let Ok(document) = url::Url::parse(document_url.trim()) else {
        return false;
    };
    if !document.scheme().eq_ignore_ascii_case("file") || !is_local_file_url(&document) {
        return false;
    }
    let (Ok(document_path), Ok(target_path)) =
        (document.to_file_path(), target.to_file_path())
    else {
        return false;
    };
    let root = work_folder();
    path_within(&root, &document_path) && path_within(&root, &target_path)
}

/// Client-driven navigation (CDP, `browser open`) to `resource_url`: the
/// agent's choice, allowed for `file:` targets below the work folder and
/// for anything that is not a file load.
pub fn client_may_open(resource_url: &str) -> bool {
    let Ok(target) = url::Url::parse(resource_url.trim()) else {
        return false;
    };
    if !target.scheme().eq_ignore_ascii_case("file") {
        return true;
    }
    if !is_local_file_url(&target) {
        return false;
    }
    let Ok(path) = target.to_file_path() else {
        return false;
    };
    path_within(&work_folder(), &path)
}

/// The single open refuses a trailing link through `O_NOFOLLOW` from
/// libc (hard-coded the x86 number, which is wrong on
/// ARM Linux). Linux-only; other targets open without it and verify
/// below instead.

/// Open `path` once, below `root`, and return the open descriptor after
/// verifying — through the descriptor itself, never the path again —
/// that the opened file really lies below the work folder.
/// A path outside is [`FILE_LOAD_REFUSED`]; a trailing link refused by
/// the open, a parent link caught by the descriptor check, or any I/O
/// failure is [`FILE_READ_FAILED`]. Sanitized: no paths.
fn open_confined(path: &Path, root: &Path) -> Result<std::fs::File, &'static str> {
    if !path_within(root, path) {
        return Err(FILE_LOAD_REFUSED);
    }
    #[cfg(target_os = "linux")]
    let file = {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|_| FILE_READ_FAILED)?
    };
    #[cfg(not(target_os = "linux"))]
    let file = std::fs::File::open(path).map_err(|_| FILE_READ_FAILED)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd as _;
        let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .map_err(|_| FILE_READ_FAILED)?;
        let real_root = root.canonicalize().map_err(|_| FILE_READ_FAILED)?;
        if !real.starts_with(&real_root) {
            return Err(FILE_LOAD_REFUSED);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let real_root = root.canonicalize().map_err(|_| FILE_READ_FAILED)?;
        let real = path.canonicalize().map_err(|_| FILE_READ_FAILED)?;
        if !real.starts_with(&real_root) {
            return Err(FILE_LOAD_REFUSED);
        }
    }
    Ok(file)
}

/// Second wall: open `url` once below the work folder (no links out)
/// and read it through that same descriptor. The size is checked on the
/// descriptor before and after the read; every failure is sanitized.
pub async fn read_confined_file(
    url: &url::Url,
    max_response_bytes: usize,
) -> Result<Vec<u8>, crate::ObscuraNetError> {
    use crate::ObscuraNetError;
    let failed = || ObscuraNetError::Network(FILE_READ_FAILED.to_string());
    let path = url.to_file_path().map_err(|_| failed())?;
    let root = work_folder();
    let file =
        open_confined(&path, &root).map_err(|text| ObscuraNetError::Network(text.to_string()))?;
    let metadata = file.metadata().map_err(|_| failed())?;
    if !metadata.is_file() || metadata.len() > max_response_bytes as u64 {
        return Err(ObscuraNetError::Network(
            if metadata.is_file() {
                FILE_TOO_LARGE
            } else {
                FILE_READ_FAILED
            }
            .to_string(),
        ));
    }
    use tokio::io::AsyncReadExt as _;
    let file = tokio::fs::File::from_std(file);
    let mut body = Vec::new();
    file.take((max_response_bytes as u64).saturating_add(1))
        .read_to_end(&mut body).await.map_err(|_| failed())?;
    if body.len() > max_response_bytes {
        return Err(ObscuraNetError::Network(FILE_TOO_LARGE.to_string()));
    }
    Ok(body)
}

/// Second wall for raw paths (CDP file input): the same open-once-and-
/// read, synchronously. Sanitized: `None` carries no path and no reason.
pub fn confined_file_bytes(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let root = work_folder();
    let file = open_confined(path, &root).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
        return None;
    }
    let mut body = Vec::new();
    file.take(64 * 1024 * 1024 + 1).read_to_end(&mut body).ok()?;
    (body.len() <= 64 * 1024 * 1024).then_some(body)
}

/// Content type by extension for confined file reads.
pub fn file_content_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension().and_then(|name| name.to_str())?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "application/javascript",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    })
}

/// A local file loads only as what it is: from a page
/// whose top document is local, a script or module ends in `.js`, `.mjs`
/// or `.cjs` and a style sheet in `.css`. Anything else run as a script
/// would turn its own text into readable code (a `KEY="value"` file sets
/// a variable the page then reads), so it is refused with the sentence
/// below, which names the file the page itself chose plus the reason.
pub fn script_path_ok(path: &Path) -> bool {
    path.extension()
        .and_then(|name| name.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "js" | "mjs" | "cjs"
            )
        })
}

/// Whether `path` may load as a style sheet: `.css` only.
pub fn stylesheet_path_ok(path: &Path) -> bool {
    path.extension()
        .and_then(|name| name.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("css"))
}

/// One refusal sentence for a mistyped local file. The page named the
/// file, so repeating the URL leaks nothing; the reason is fixed text.
/// `kind` is one of "a script", "a module", "a style sheet", "an image",
/// "a font".
pub fn refused_as(url: &str, kind: &str, reason: &str) -> String {
    format!("refused to load {url} as {kind}: {reason}")
}

/// Whether `value` names a `file:` address, including spellings the URL
/// parser rejects (a bare `file:` prefix) so they cannot slip past.
fn css_value_is_file_scheme(value: &str) -> bool {
    url::Url::parse(value)
        .map(|url| url.scheme().eq_ignore_ascii_case("file"))
        .unwrap_or_else(|_| {
            value
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("file:")
        })
}

/// Drop `url(file:...)` references from a style sheet that is not
/// itself a local file: whoever names the address must
/// be the local page or a local file, for every kind — and a `url()`
/// for a font or an image names one. The sheet keeps its rules, but
/// every `file:` address in a `url()` becomes one fixed inert address
/// (`about:blank`, which no loader fetches), so the warmup, the render
/// loads and the computed style below cannot tell sheets apart. A
/// sheet from a work-folder file passes through byte-identical
/// (honest use); inline `<style>` and attributes never pass through
/// here at all (the page's own text names those). Comments and quoted
/// strings are left alone; an unterminated `url(` is kept verbatim.
pub fn stylesheet_without_remote_file_urls(css: &str, sheet_url: &str) -> String {
    if document_is_local_file(sheet_url) {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    let mut index = 0usize;
    while index < css.len() {
        let rest = &css[index..];
        if rest.starts_with("/*") {
            if let Some(end) = rest[2..].find("*/") {
                let length = end + 4;
                out.push_str(&rest[..length]);
                index += length;
            } else {
                out.push_str(rest);
                break;
            }
            continue;
        }
        let Some(first) = rest.chars().next() else {
            break;
        };
        if first == '"' || first == '\'' {
            let quote = first;
            let mut escaped = false;
            let mut length = quote.len_utf8();
            for ch in rest[quote.len_utf8()..].chars() {
                length += ch.len_utf8();
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    break;
                }
            }
            out.push_str(&rest[..length]);
            index += length;
            continue;
        }
        let is_url = rest
            .get(..4)
            .map_or(false, |prefix| prefix.eq_ignore_ascii_case("url("));
        if !is_url {
            out.push(first);
            index += first.len_utf8();
            continue;
        }
        let mut quote = None;
        let mut escaped = false;
        let mut end = None;
        for (offset, ch) in rest[4..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            match quote {
                Some(open) if ch == open => quote = None,
                Some(_) => {}
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch == ')' => {
                    end = Some(4 + offset);
                    break;
                }
                None => {}
            }
        }
        let Some(end) = end else {
            out.push_str(rest);
            break;
        };
        let raw = rest[4..end].trim();
        let value = if raw.len() >= 2
            && ((raw.starts_with('"') && raw.ends_with('"'))
                || (raw.starts_with('\'') && raw.ends_with('\'')))
        {
            &raw[1..raw.len() - 1]
        } else {
            raw
        };
        if !value.is_empty() && css_value_is_file_scheme(value) {
            out.push_str("url(\"about:blank\")");
        } else {
            out.push_str(&rest[..=end]);
        }
        index += end + 1;
    }
    out
}

/// Whether `text` is a [`refused_as`] sentence. Type refusals pass
/// through the module loader's file-URL hiding untouched: they carry
/// only what the page already named plus fixed reason text.
pub fn is_type_refusal(text: &str) -> bool {
    text.starts_with("refused to load ")
}

/// Whether `bytes` start like a known image: PNG, JPEG, GIF, WebP,
/// BMP, ICO, or SVG (leading whitespace and a BOM skipped). Anything
/// else never loads as an image from a local file.
pub fn bytes_look_like_image(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"BM")
        || bytes.starts_with(&[0x00, 0x00, 0x01, 0x00])
    {
        return true;
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && bytes[8..12] == *b"WEBP" {
        return true;
    }
    let text = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let start = text
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(text.len());
    let text = &text[start..];
    text.starts_with(b"<svg")
        || (text.starts_with(b"<?xml")
            && text
                .windows(4)
                .take(512)
                .any(|window| window == b"<svg"))
}

/// Whether `bytes` start like a known font: WOFF, WOFF2, TrueType,
/// OpenType, or a TrueType collection.
pub fn bytes_look_like_font(bytes: &[u8]) -> bool {
    bytes.starts_with(b"wOFF")
        || bytes.starts_with(b"wOF2")
        || bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
        || bytes.starts_with(b"OTTO")
        || bytes.starts_with(b"ttcf")
        || bytes.starts_with(b"true")
        || bytes.starts_with(b"typ1")
}

#[cfg(test)]
mod importer_rule_tests {
    use super::{FileLoadKind, stylesheet_without_remote_file_urls, top_page_static_file_load_allowed, work_folder};

    fn work_url(name: &str) -> String {
        url::Url::from_file_path(work_folder().join(name))
            .unwrap()
            .to_string()
    }

    /// The importer counts for every kind — the page's own
    /// text, a local module, a local style sheet allow; a web importer
    /// or an unknown one refuses; redirects and Frame/Worker/Fetch
    /// refuse whatever the importer.
    #[test]
    fn importer_counts_for_every_kind() {
        let top = work_url("obscura-origin-top.html");
        let local_module = work_url("obscura-origin-mod.mjs");
        let local_sheet = work_url("obscura-origin-sheet.css");
        let script = work_url("obscura-origin-a.js");
        let sheet = work_url("obscura-origin-b.css");
        let image = work_url("obscura-origin-c.png");
        let allowed = [
            (FileLoadKind::Script, script.as_str()),
            (FileLoadKind::Module, script.as_str()),
            (FileLoadKind::Stylesheet, sheet.as_str()),
            (FileLoadKind::Image, image.as_str()),
            (FileLoadKind::Font, image.as_str()),
        ];
        for (kind, target) in allowed {
            for importer in [top.as_str(), local_module.as_str(), local_sheet.as_str()] {
                assert!(
                    top_page_static_file_load_allowed(&top, &top, importer, target, false, kind),
                    "local importer allows {kind:?}"
                );
            }
            for importer in [
                "http://127.0.0.1:9/cdn.mjs",
                "https://cdn.test/x.css",
                "data:text/javascript,export1",
                "blob:http://127.0.0.1:9/u",
                "",
                "about:srcdoc",
            ] {
                assert!(
                    !top_page_static_file_load_allowed(&top, &top, importer, target, false, kind),
                    "web or unknown importer refuses {kind:?}"
                );
            }
            assert!(
                !top_page_static_file_load_allowed(&top, &top, &top, target, true, kind),
                "a redirect refuses {kind:?}"
            );
        }
        for kind in [FileLoadKind::Frame, FileLoadKind::Worker, FileLoadKind::Fetch] {
            assert!(
                !top_page_static_file_load_allowed(&top, &top, &top, &script, false, kind),
                "no importer loads {kind:?}"
            );
        }
        // A frame's own text names nothing: the loading document check
        // refuses before the importer is even asked.
        assert!(!top_page_static_file_load_allowed(
            &top,
            "about:srcdoc",
            "about:srcdoc",
            &script,
            false,
            FileLoadKind::Script
        ));
    }

    #[test]
    fn paint_checks_the_source_of_each_address() {
        for url in ["file:///work/p.png", "fIlE:/work/p.png", "sprite.svg#s", "/work/p.png"] {
            assert!(super::paint_source_allowed(true, url));
            assert!(!super::paint_source_allowed(false, url));
        }
        for url in ["http://localhost/p.png", "https://example.test/p.png", "data:,x"] {
            assert!(super::paint_source_allowed(false, url));
        }
    }

    /// A sheet that is not a local file loses its `file:`
    /// addresses; a local sheet passes through byte-identical.
    #[test]
    fn remote_sheet_loses_file_urls() {
        let css = "body{background:url(\"file:///work/a.png\")}div{background:url(file:///work/b.png)}\
p{background:URL('FILE:///work/c.png')}span{background:url(http://127.0.0.1:9/d.png)}\
@font-face{font-family:f;src:url('file:///work/e.woff')}i{content:\"url(file:///work/no.png)\"}\
/* url(file:///work/comment.png) */";
        let stripped = stylesheet_without_remote_file_urls(css, "http://127.0.0.1:9/cdn.css");
        // All four `url(file:...)` addresses are gone (quoted, bare,
        // upper-case, font `src`); the http one stays.
        assert_eq!(
            stripped.matches("url(\"about:blank\")").count(),
            4,
            "{stripped}"
        );
        assert!(stripped.contains("http://127.0.0.1:9/d.png"), "{stripped}");
        // Comments and quoted strings are not addresses: left alone.
        assert!(stripped.contains("url(file:///work/no.png)"), "{stripped}");
        assert!(stripped.contains("url(file:///work/comment.png)"), "{stripped}");
        let local = work_url("obscura-origin-local.css");
        assert_eq!(stylesheet_without_remote_file_urls(css, &local), css);
        // An unterminated url( is kept verbatim.
        let broken = "body{background:url(\"file:///work/a.png\"";
        assert_eq!(
            stylesheet_without_remote_file_urls(broken, "http://127.0.0.1:9/c.css"),
            broken
        );
    }
}

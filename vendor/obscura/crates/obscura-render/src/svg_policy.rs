//! One constructor for usvg's options: no library opens a
//! path by itself.
//!
//! usvg's default `<image href>` resolver reads the named path straight
//! from the disk, so an SVG that came from the web painted a local file
//! — even one outside the opened folder — into `browser shot`. Every
//! `usvg::Tree::from_data` in the engine goes through
//! [`usvg_options_for_svg`], whose resolvers answer only through the one
//! file rule: an SVG from the web gets nothing local; an SVG of the
//! opened folder gets what a page of the folder would get as an image;
//! `data:` works as before under a size cap. `resources_dir` stays
//! unset: relative addresses resolve against the SVG's own URL, never
//! against a process directory. Nested SVGs inherit the same resolvers
//! through `Tree::from_data_nested` (whose string arm already ignores
//! external files, per the SVG specification).
//!
//! The xtask `vendor_usvg_options_go_through_policy` test refuses
//! `usvg::Options::default()` anywhere else in the engine.

use std::sync::Arc;

/// The largest single `<image href>` payload the SVG resolvers below
/// accept, whether from `data:` or from a work-folder file. The page
/// transport caps whole images at 64 MiB; a sub-image inside an SVG is
/// one embedded asset among others, so it answers to the tighter
/// 16 MiB cap the transport uses for fonts and style sheets.
pub const SVG_SUBRESOURCE_MAX_BYTES: usize = 16 * 1024 * 1024;

/// THE usvg options constructor: the only place in the engine that may
/// call `usvg::Options::default()`. `top_document_url` is the page's own
/// document URL (never the `<base>`-resolved base: a page-controlled
/// base must not widen policy), `svg_url` the URL the SVG bytes came
/// from — the top document itself for an inline `<svg>`, the resolved
/// resource URL for an external one, `""` where the caller sizes only
/// (sizing never needs sub-images, so unknown callers get none).
pub fn usvg_options_for_svg(top_document_url: &str, svg_url: &str) -> usvg::Options<'static> {
    let mut opts = usvg::Options::default();
    // Never resolve against a process directory: relative addresses
    // resolve against the SVG's own URL in `resolve_string_href`.
    opts.resources_dir = None;
    let top = top_document_url.to_owned();
    let svg = svg_url.to_owned();
    let data_top = top.clone();
    let data_svg = svg.clone();
    opts.image_href_resolver = usvg::ImageHrefResolver {
        resolve_data: Box::new(move |mime, data, opts| {
            resolve_data_href(&data_top, &data_svg, mime, data, opts)
        }),
        resolve_string: Box::new(move |href, opts| resolve_string_href(&top, &svg, href, opts)),
    };
    opts
}

/// A `data:` `<image href>`: the same formats usvg's own data resolver
/// accepts, under [`SVG_SUBRESOURCE_MAX_BYTES`]. `data:` never names a
/// file, so the one rule has nothing to refuse here.
fn resolve_data_href(
    _top_document_url: &str,
    _svg_url: &str,
    mime: &str,
    data: Arc<Vec<u8>>,
    opts: &usvg::Options,
) -> Option<usvg::ImageKind> {
    if data.len() > SVG_SUBRESOURCE_MAX_BYTES {
        return None;
    }
    match mime {
        "image/jpg" | "image/jpeg" => Some(usvg::ImageKind::JPEG(data)),
        "image/png" => Some(usvg::ImageKind::PNG(data)),
        "image/gif" => Some(usvg::ImageKind::GIF(data)),
        "image/webp" => Some(usvg::ImageKind::WEBP(data)),
        "image/svg+xml" => nested_svg(&data, opts),
        "text/plain" => match image_kind_for_magic(&data) {
            Some(kind) => Some(kind(data)),
            None => nested_svg(&data, opts),
        },
        _ => None,
    }
}

/// A plain-string `<image href>`: only a `file:` address the one rule
/// allows as an image — the top document a local page, the SVG itself a
/// local file that names it, no redirect, below the work folder — is
/// read, through the same confined single open every other file load
/// uses. Anything else (`http(s)`, `data:`, unknown schemes, relative
/// addresses without a local SVG base) resolves to nothing: paint does
/// no network of its own, matching usvg's default for URLs.
fn resolve_string_href(
    top_document_url: &str,
    svg_url: &str,
    href: &str,
    opts: &usvg::Options,
) -> Option<usvg::ImageKind> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    // An absolute address stands on its own; a relative one (or an
    // absolute filesystem path) resolves against the SVG's own URL.
    let candidate = if let Ok(absolute) = url::Url::parse(href) {
        absolute
    } else {
        let base = url::Url::parse(svg_url.trim()).ok()?;
        base.join(href).ok()?
    };
    if !candidate.scheme().eq_ignore_ascii_case("file") {
        return None;
    }
    if !obscura_net::file_policy::top_page_static_file_load_allowed(
        top_document_url,
        top_document_url,
        svg_url,
        candidate.as_str(),
        false,
        obscura_net::file_policy::FileLoadKind::Image,
    ) {
        return None;
    }
    let path = candidate.to_file_path().ok()?;
    let bytes = obscura_net::file_policy::confined_file_bytes(&path)?;
    if bytes.len() > SVG_SUBRESOURCE_MAX_BYTES {
        return None;
    }
    let is_svg = path
        .extension()
        .and_then(|name| name.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("svg") || extension.eq_ignore_ascii_case("svgz")
        });
    if is_svg {
        return nested_svg(&bytes, opts);
    }
    let bytes = Arc::new(bytes);
    image_kind_for_magic(&bytes).map(|kind| kind(bytes))
}

/// Parse nested SVG bytes with the caller's own options: the nested
/// document keeps our `data:` resolver (with its cap) and ignores file
/// addresses, per the SVG specification.
fn nested_svg(data: &[u8], opts: &usvg::Options) -> Option<usvg::ImageKind> {
    usvg::Tree::from_data_nested(data, opts)
        .ok()
        .map(usvg::ImageKind::SVG)
}

/// The raster kind for magic bytes, mirroring usvg's own sniffing (PNG,
/// JPEG, GIF, WebP). Anything else is not an image we decode.
fn image_kind_for_magic(bytes: &[u8]) -> Option<fn(Arc<Vec<u8>>) -> usvg::ImageKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(usvg::ImageKind::PNG)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(usvg::ImageKind::JPEG)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(usvg::ImageKind::GIF)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && bytes[8..12] == *b"WEBP" {
        Some(usvg::ImageKind::WEBP)
    } else {
        None
    }
}

#[cfg(test)]
mod svg_policy_tests {
    use super::{usvg_options_for_svg, SVG_SUBRESOURCE_MAX_BYTES};

    /// A 1x1 red PNG.
    const RED_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xfb, 0x03, 0x0e, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn work_url(dir: &std::path::Path, name: &str) -> String {
        url::Url::from_file_path(dir.join(name))
            .unwrap()
            .to_string()
    }

    fn image_with_href(href: &str) -> Vec<u8> {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\
             <image href=\"{href}\" x=\"0\" y=\"0\" width=\"10\" height=\"10\"/></svg>"
        )
        .into_bytes()
    }

    fn image_node_count(tree: &usvg::Tree) -> usize {
        fn walk(group: &usvg::Group) -> usize {
            group
                .children()
                .iter()
                .map(|node| match node {
                    usvg::Node::Image(_) => 1,
                    usvg::Node::Group(child) => walk(child),
                    _ => 0,
                })
                .sum()
        }
        walk(tree.root())
    }

    /// The string resolver answers through the one rule —
    /// a web SVG gets nothing local even when the file sits in the work
    /// folder (the importer refuses, not the containment), a work-folder
    /// SVG loads its own picture, and nothing outside the folder loads.
    /// One test holds the work-folder variable for the whole table, so it
    /// cannot race a sibling even under a threaded runner.
    #[test]
    fn svg_image_href_answers_through_the_one_rule() {
        let dir = std::env::temp_dir().join(format!("obscura-policy-svg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pix.png"), RED_PNG).unwrap();
        let outside = std::env::temp_dir().join(format!("obscura-policy-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("pix.png"), RED_PNG).unwrap();
        std::env::set_var(
            obscura_net::file_policy::WORK_FOLDER_ENV,
            dir.to_string_lossy().into_owned(),
        );
        let inside_href = work_url(&dir, "pix.png");
        let outside_href = work_url(&outside, "pix.png");
        let absolute_path = dir.join("pix.png").to_string_lossy().into_owned();
        // A web SVG gets nothing local: neither an absolute file address,
        // nor a filesystem path, nor a relative name — even though the
        // file is inside the work folder (the importer refuses).
        let web = usvg_options_for_svg("http://127.0.0.1:9/page.html", "http://127.0.0.1:9/e.svg");
        for href in [&inside_href, &absolute_path, &"pix.png".to_string()] {
            let tree = usvg::Tree::from_data(&image_with_href(href), &web).unwrap();
            assert_eq!(
                image_node_count(&tree),
                0,
                "a web SVG resolves no local file: {href}"
            );
        }
        // A work-folder SVG loads its own picture, relatively and
        // absolutely — and nothing outside the folder.
        let page = work_url(&dir, "page.html");
        let svg = work_url(&dir, "pic.svg");
        let local = usvg_options_for_svg(&page, &svg);
        for href in ["pix.png".to_string(), inside_href] {
            let tree = usvg::Tree::from_data(&image_with_href(&href), &local).unwrap();
            assert_eq!(
                image_node_count(&tree),
                1,
                "a work-folder SVG loads its own picture: {href}"
            );
        }
        let tree = usvg::Tree::from_data(&image_with_href(&outside_href), &local).unwrap();
        assert_eq!(
            image_node_count(&tree),
            0,
            "a work-folder SVG loads nothing outside"
        );
        std::env::remove_var(obscura_net::file_policy::WORK_FOLDER_ENV);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    /// `data:` images work as before, over the cap they do not.
    #[test]
    fn data_images_work_under_the_cap_only() {
        use base64::Engine as _;
        let opts = usvg_options_for_svg("http://127.0.0.1:9/p.html", "http://127.0.0.1:9/e.svg");
        let small = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(RED_PNG)
        );
        let tree = usvg::Tree::from_data(&image_with_href(&small), &opts).unwrap();
        assert_eq!(image_node_count(&tree), 1, "small data: images load");
        let big = vec![0u8; SVG_SUBRESOURCE_MAX_BYTES + 1];
        let href = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&big)
        );
        let tree = usvg::Tree::from_data(&image_with_href(&href), &opts).unwrap();
        assert_eq!(
            image_node_count(&tree),
            0,
            "data: images over the cap do not"
        );
    }

    /// No `resources_dir` — relative addresses never fall
    /// back to a process directory.
    #[test]
    fn no_resources_dir() {
        let opts = usvg_options_for_svg("http://127.0.0.1:9/p.html", "http://127.0.0.1:9/e.svg");
        assert!(opts.resources_dir.is_none(), "no resources_dir");
    }
}

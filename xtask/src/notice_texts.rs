//! Licence texts that travel with a binary copy: publish each component's
//! own files verbatim and add the pinned standard texts its SPDX expression
//! requires. Only whole-text equality modulo whitespace can suppress a
//! standard text. An untabled ID requires a published licence file.
//! Missing optional sources are labelled and refused by release verification.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const FALLBACK_DIR: &str = "tools/release/license-texts";
const MAX_DEPTH: usize = 4;
const MAX_SCAN_ENTRIES: usize = 100_000;
pub(crate) const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub(crate) const TEXTS_MAX_BYTES: u64 = 64 * 1024 * 1024;

struct StandardLicence {
    id: &'static str,
    file: &'static str,
    sha256: &'static str,
}

const STANDARD_LICENCES: &[StandardLicence] = &[
    StandardLicence {
        id: "0BSD",
        file: "0BSD.txt",
        sha256: "dc7461f457039624e9c283807e4522ee826c76461751367cdfff01d9204163b8",
    },
    StandardLicence {
        id: "Apache-2.0",
        file: "Apache-2.0.txt",
        sha256: "c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4",
    },
    StandardLicence {
        id: "BSD-2-Clause",
        file: "BSD-2-Clause.txt",
        sha256: "26336cbc907f15ed7a8d17a3fd7a01ae6d16fbf6401e5861aee11246d242a92a",
    },
    StandardLicence {
        id: "BSD-3-Clause",
        file: "BSD-3-Clause.txt",
        sha256: "db58f878e5d0bafe2403d7e113052f7de6148028b83d2aa47c09853c659e593d",
    },
    StandardLicence {
        id: "BSL-1.0",
        file: "BSL-1.0.txt",
        sha256: "c9bff75738922193e67fa726fa225535870d2aa1059f91452c411736284ad566",
    },
    StandardLicence {
        id: "Bitstream-Vera",
        file: "Bitstream-Vera.txt",
        sha256: "be645bb748313c1c4e0df84ae60f787235442fe0f8d054c079ba9452a8ed1ff0",
    },
    StandardLicence {
        id: "CC0-1.0",
        file: "CC0-1.0.txt",
        sha256: "a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499",
    },
    StandardLicence {
        id: "CDLA-Permissive-2.0",
        file: "CDLA-Permissive-2.0.txt",
        sha256: "e271993808fec50ab29350b39539cdec611a9103f827e0aa26d61da70e2d33f8",
    },
    StandardLicence {
        id: "GPL-2.0-only",
        file: "GPL-2.0-only.txt",
        sha256: "f9c375a1be4a41f7b70301dd83c91cb89e41567478859b77eef375a52d782505",
    },
    StandardLicence {
        id: "IJG",
        file: "IJG.txt",
        sha256: "9b347818e9332f4d6db13db07432a63de0f8683a2def1d0be646694c9f452821",
    },
    StandardLicence {
        id: "ISC",
        file: "ISC.txt",
        sha256: "450b23cb7c68d7e94b5e1e74ff64a45e1076b2dfe425b68117b4af43cbb038b8",
    },
    StandardLicence {
        id: "LGPL-2.1-or-later",
        file: "LGPL-2.1-or-later.txt",
        sha256: "20e50fe7aae3e56378ebf0417d9de904f55a0e61e4df315333e632a4d3555d95",
    },
    StandardLicence {
        id: "LLVM-exception",
        file: "LLVM-exception.txt",
        sha256: "a07fa5b05f60c6fc22d8fbae191bcf99833fe801dea298946f740e9e555c8bcb",
    },
    StandardLicence {
        id: "MIT",
        file: "MIT.txt",
        sha256: "aabb41cb91d5a17f9c895a13e2cd4f42c6552887ec4398620e68b0d8f946d996",
    },
    StandardLicence {
        id: "MIT-0",
        file: "MIT-0.txt",
        sha256: "9a3aeb3f63659c4c6302d315e1d98784d1e8559858a47ff9562e091bb922d28d",
    },
    StandardLicence {
        id: "MPL-2.0",
        file: "MPL-2.0.txt",
        sha256: "fab3dd6bdab226f1c08630b1dd917e11fcb4ec5e1e020e2c16f83a0a13863e85",
    },
    StandardLicence {
        id: "OFL-1.1",
        file: "OFL-1.1.txt",
        sha256: "6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2",
    },
    StandardLicence {
        id: "Unicode-3.0",
        file: "Unicode-3.0.txt",
        sha256: "f7db81051789b729fea528a63ec4c938fdcb93d9d61d97dc8cc2e9df6d47f2a1",
    },
    StandardLicence {
        id: "Unlicense",
        file: "Unlicense.txt",
        sha256: "7e12e5df4bae12cb21581ba157ced20e1986a0508dd10d0e8a4ab9a4cf94e85c",
    },
    StandardLicence {
        id: "Zlib",
        file: "Zlib.txt",
        sha256: "6d4351f2e9d69b363f27c585e0a0c15dabadd3bbcdbd7e36af1e4d7971fa7c5f",
    },
];
const LICENCE_NAMES: &[&str] = &[
    "license",
    "licenses",
    "licence",
    "licences",
    "copying",
    "unlicense",
];
const NOTICE_NAMES: &[&str] = &["copyright", "copyrights", "notice", "notices"];

pub struct Component {
    pub name: String,
    pub version: String,
    pub license: String,
    pub authors: String,
    pub dir: PathBuf,
    /// Explicit license files, read instead of scanning `dir` (embedded
    /// fonts and natively linked libraries, whose texts live beside the
    /// engine, not in a crate source).
    pub texts: Option<Vec<PublishedFile>>,
    /// True when the sources may be absent from this machine (engine-only
    /// crates on a host that never built the engine): a missing `dir` then
    /// renders a placeholder block that the release packaging refuses,
    /// instead of failing the texts run. Crates whose sources must be here
    /// keep failing closed on a missing `dir`.
    pub optional: bool,
    /// Why this entry has no text (a licence file no host here carries).
    /// The texts render the reason as its block, and verification fails
    /// naming the entry until a text replaces it.
    pub missing_reason: Option<String>,
}

#[derive(Debug)]
pub struct PublishedFile {
    pub path: PathBuf,
    pub sha256: String,
}

/// The marker a placeholder block carries; the release packaging fails
/// when the generated texts contain it, so a placeholder never ships.
pub const SOURCE_MISSING_MARKER: &str = "WEFTON-LICENSE-SOURCE-MISSING";

fn placeholder(part: &Component) -> String {
    format!(
        "{SOURCE_MISSING_MARKER}: the sources of {} {} ({}) are not on this machine, \
         so its full license text is not included here. The release packaging writes \
         the full text from the locked sources. / \
         {SOURCE_MISSING_MARKER}：本機沒有 {} {} ({}) 的原始碼，\
         故未收錄其完整授權文字。發行打包會從鎖定的原始碼寫出完整文字。",
        part.name, part.version, part.license, part.name, part.version, part.license
    )
}

/// A real MIT text for unit tests.
#[cfg(test)]
pub(crate) const MIT_TEXT_FOR_TESTS: &str = "The MIT License (MIT)\n\nCopyright (c) 2020 the test authors\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software and associated documentation files (the \"Software\"), to deal\nin the Software without restriction, including without limitation the rights\nto use, copy, modify, merge, publish, distribute, sublicense, and/or sell\ncopies of the Software, and to permit persons to whom the Software is\nfurnished to do so, subject to the following conditions:\n\nThe above copyright notice and this permission notice shall be included in all\ncopies or substantial portions of the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\nIMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\nFITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE\nAUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\nLIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,\nOUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE\nSOFTWARE.\n";

/// A block for an entry without a text: its reason, rendered so a human
/// sees what is missing. It never validates as real (see [`verify_blocks`]).
fn reason_block(part: &Component, reason: &str) -> String {
    format!(
        "{} {} ({}): {reason}",
        part.name, part.version, part.license
    )
}

pub(crate) fn label(name: &str, version: &str, license: &str) -> String {
    format!("{name} {version} ({license})")
}

fn is_text_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if [".rs", ".sh", ".py", ".toml", ".json"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return false;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| LICENCE_NAMES.contains(&word) || NOTICE_NAMES.contains(&word))
}

fn is_licence_name(path: &Path, explicit: bool) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let lower = name.to_ascii_lowercase();
    let mut words = lower.split(|c: char| !c.is_ascii_alphanumeric());
    words.clone().any(|word| LICENCE_NAMES.contains(&word))
        || (explicit && !words.any(|word| NOTICE_NAMES.contains(&word)))
}

/// Read one file through a single open handle, refusing files over `cap`.
pub(crate) fn read_bounded(path: &Path, cap: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(cap + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(std::io::Error::other("file exceeds the read cap"));
    }
    Ok(bytes)
}

/// Licence files of the crate and of the foreign code it carries, sorted.
fn licence_files(
    dir: &Path,
    depth: usize,
    remaining: &mut usize,
    found: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        *remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| std::io::Error::other("source exceeds the licence scan entry cap"))?;
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() && depth < MAX_DEPTH {
            licence_files(&path, depth + 1, remaining, found)?;
        } else if kind.is_file() && is_text_name(&entry.file_name().to_string_lossy()) {
            found.push(path);
        }
    }
    Ok(())
}

#[derive(Debug)]
enum SpdxExpr {
    Id(String),
    With(String, String),
    And(Vec<SpdxExpr>),
    Or(Vec<SpdxExpr>),
}

#[derive(Debug, PartialEq, Eq)]
enum Tok {
    LParen,
    RParen,
    And,
    Or,
    With,
    Word(String),
}

fn tokenize_spdx(expr: &str) -> Result<Vec<Tok>, String> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, tokens: &mut Vec<Tok>| {
        if word.is_empty() {
            return;
        }
        let taken = std::mem::take(word);
        match taken.as_str() {
            "AND" => tokens.push(Tok::And),
            "OR" => tokens.push(Tok::Or),
            "WITH" => tokens.push(Tok::With),
            _ => tokens.push(Tok::Word(taken)),
        }
    };
    for ch in expr.chars() {
        match ch {
            '(' => {
                flush(&mut word, &mut tokens);
                tokens.push(Tok::LParen);
            }
            ')' => {
                flush(&mut word, &mut tokens);
                tokens.push(Tok::RParen);
            }
            '/' => {
                flush(&mut word, &mut tokens);
                tokens.push(Tok::Or);
            }
            c if c.is_whitespace() => flush(&mut word, &mut tokens),
            c => word.push(c),
        }
    }
    flush(&mut word, &mut tokens);
    if tokens.is_empty() {
        return Err(format!("empty licence expression: {expr}"));
    }
    Ok(tokens)
}

struct SpdxParser<'a> {
    tokens: &'a [Tok],
    pos: usize,
}

impl<'a> SpdxParser<'a> {
    fn parse_or(&mut self) -> Result<SpdxExpr, String> {
        let mut items = vec![self.parse_and()?];
        while self.pos < self.tokens.len() && self.tokens[self.pos] == Tok::Or {
            self.pos += 1;
            items.push(self.parse_and()?);
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(SpdxExpr::Or(items))
        }
    }

    fn parse_and(&mut self) -> Result<SpdxExpr, String> {
        let mut items = vec![self.parse_atom()?];
        while self.pos < self.tokens.len() && self.tokens[self.pos] == Tok::And {
            self.pos += 1;
            items.push(self.parse_atom()?);
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(SpdxExpr::And(items))
        }
    }

    fn parse_atom(&mut self) -> Result<SpdxExpr, String> {
        match self.tokens.get(self.pos) {
            Some(Tok::LParen) => {
                self.pos += 1;
                let inner = self.parse_or()?;
                if self.tokens.get(self.pos) != Some(&Tok::RParen) {
                    return Err("unclosed '(' in licence expression".to_string());
                }
                self.pos += 1;
                Ok(inner)
            }
            Some(Tok::Word(id)) => {
                self.pos += 1;
                if self.tokens.get(self.pos) == Some(&Tok::With) {
                    self.pos += 1;
                    match self.tokens.get(self.pos) {
                        Some(Tok::Word(exc)) => {
                            self.pos += 1;
                            Ok(SpdxExpr::With(id.clone(), exc.clone()))
                        }
                        _ => Err(format!("missing exception after WITH in {id}")),
                    }
                } else {
                    Ok(SpdxExpr::Id(id.clone()))
                }
            }
            _ => Err("unexpected token in licence expression".to_string()),
        }
    }
}

fn parse_spdx(expr: &str) -> Result<SpdxExpr, String> {
    if expr.len() > 4096 {
        return Err("licence expression exceeds the length cap".to_string());
    }
    let tokens = tokenize_spdx(expr)?;
    if tokens.len() > 256 {
        return Err("licence expression exceeds the token cap".to_string());
    }
    let mut parser = SpdxParser {
        tokens: &tokens,
        pos: 0,
    };
    let parsed = parser.parse_or()?;
    if parser.pos != tokens.len() {
        return Err(format!("trailing tokens in licence expression: {expr}"));
    }
    Ok(parsed)
}

fn lookup_licence(id: &str) -> Option<&'static StandardLicence> {
    STANDARD_LICENCES.iter().find(|entry| entry.id == id)
}

struct Selection<'a> {
    ids: Vec<&'a str>,
    name: String,
    chose_or: bool,
}

fn select_members(expr: &SpdxExpr, has_own_licence: bool) -> Result<Selection<'_>, &str> {
    let check_id = |id| {
        if has_own_licence || lookup_licence(id).is_some() {
            Ok(id)
        } else {
            Err(id)
        }
    };
    match expr {
        SpdxExpr::Id(id) => Ok(Selection {
            ids: vec![check_id(id)?],
            name: id.clone(),
            chose_or: false,
        }),
        SpdxExpr::With(id, exception) => Ok(Selection {
            ids: vec![check_id(id)?, check_id(exception)?],
            name: format!("{id} WITH {exception}"),
            chose_or: false,
        }),
        SpdxExpr::And(terms) => {
            let mut ids = Vec::new();
            let mut names = Vec::new();
            let mut chose_or = false;
            for term in terms {
                let picked = select_members(term, has_own_licence)?;
                ids.extend(picked.ids);
                names.push(picked.name);
                chose_or |= picked.chose_or;
            }
            Ok(Selection {
                ids,
                name: names.join(" AND "),
                chose_or,
            })
        }
        SpdxExpr::Or(terms) => {
            // Keep the declared order. Skip branches with an untabled ID
            // the component cannot supply from its own published files.
            let mut first_missing = None;
            for term in terms {
                match select_members(term, has_own_licence) {
                    Ok(mut picked) => {
                        picked.chose_or = true;
                        return Ok(picked);
                    }
                    Err(id) => {
                        first_missing.get_or_insert(id);
                    }
                }
            }
            Err(first_missing.expect("an OR expression has at least two branches"))
        }
    }
}

fn read_standard_entry(entry: &StandardLicence, root: &Path) -> Result<Vec<u8>, String> {
    let path = root.join(FALLBACK_DIR).join(entry.file);
    let bytes = read_bounded(&path, MAX_FILE_BYTES)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if crate::notice::sha256_hex(&bytes) != entry.sha256 {
        return Err(format!(
            "standard text {} is not whole (sha256 mismatch); refusing",
            entry.file
        ));
    }
    Ok(bytes)
}

fn same_text(own: &[u8], standard: &str) -> bool {
    std::str::from_utf8(own)
        .is_ok_and(|text| text.split_whitespace().eq(standard.split_whitespace()))
}

fn is_pointer(text: &str) -> bool {
    text.len() <= 255
        && !text.contains(char::is_whitespace)
        && (text.starts_with('.') || text.contains('/') || text.contains('\\'))
}

struct RequiredText {
    bytes: Vec<u8>,
    description: String,
}

enum ComponentTexts {
    Present {
        texts: Vec<RequiredText>,
        notes: Vec<String>,
    },
    Missing {
        block: String,
        reason: Option<String>,
    },
}

/// Work out what the component must actually ship, from its own files and
/// the pinned table. The supplied notice plays no part in these decisions.
fn component_texts(root: &Path, part: &Component) -> Result<ComponentTexts, String> {
    let part_label = label(&part.name, &part.version, &part.license);
    if let Some(reason) = &part.missing_reason {
        return Ok(ComponentTexts::Missing {
            block: reason_block(part, reason),
            reason: Some(reason.clone()),
        });
    }

    let mut scanned = Vec::new();
    let files = if let Some(explicit) = &part.texts {
        explicit
            .iter()
            .map(|f| (f.path.as_path(), Some(f.sha256.as_str())))
            .collect::<Vec<_>>()
    } else {
        let mut remaining = MAX_SCAN_ENTRIES;
        match licence_files(&part.dir, 1, &mut remaining, &mut scanned) {
            Ok(()) => {}
            Err(e) if part.optional && e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ComponentTexts::Missing {
                    block: placeholder(part),
                    reason: None,
                });
            }
            Err(e) => return Err(format!("cannot list the source of {part_label}: {e}")),
        }
        scanned.sort();
        scanned.iter().map(|path| (path.as_path(), None)).collect()
    };

    let mut own = Vec::new();
    let mut own_bytes = 0;
    let mut has_own_licence = false;
    for (file, hash) in files {
        let bytes = read_bounded(file, MAX_FILE_BYTES)
            .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        if hash.is_some_and(|want| crate::notice::sha256_hex(&bytes) != want) {
            return Err(format!(
                "{part_label} file {} has a sha256 mismatch",
                file.display()
            ));
        }
        let text = std::str::from_utf8(&bytes).ok().map(str::trim);
        if text == Some("") {
            return Err(format!(
                "{part_label} has an empty licence file: {}",
                file.display()
            ));
        }
        own_bytes += bytes.len() as u64;
        if own_bytes > TEXTS_MAX_BYTES {
            return Err(format!("{part_label} exceeds the published text size cap"));
        }
        // Preserve even a dangling pointer verbatim. It carries no terms of
        // its own, and we never read a target outside the published files.
        has_own_licence |=
            is_licence_name(file, part.texts.is_some()) && !text.is_some_and(is_pointer);
        own.push(RequiredText {
            bytes,
            description: format!("published file {}", file.display()),
        });
    }

    let expr = parse_spdx(&part.license)
        .map_err(|e| format!("{part_label} cannot parse licence expression: {e}"))?;
    let chosen = select_members(&expr, has_own_licence).map_err(|id| {
        format!(
            "{part_label} requires {id}; no standard text or published licence file is available"
        )
    })?;
    let mut notes = Vec::new();
    if chosen.chose_or {
        notes.push(format!(
            "Selected licence: {} (from {})",
            chosen.name, part.license
        ));
    }
    let mut seen = BTreeSet::new();
    let mut published_ids = Vec::new();
    let mut standard = Vec::new();
    let mut needs_authors = false;
    for id in chosen.ids.into_iter().filter(|id| seen.insert(*id)) {
        let Some(entry) = lookup_licence(id) else {
            published_ids.push(id);
            continue;
        };
        let bytes = read_standard_entry(entry, root).map_err(|e| format!("{part_label}: {e}"))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|e| format!("{part_label} standard text {id}: {e}"))?;
        if own.iter().any(|file| same_text(&file.bytes, text)) {
            continue;
        }
        needs_authors |= text.contains("{authors}");
        standard.push(RequiredText {
            bytes,
            description: format!("standard text {id}"),
        });
    }
    if needs_authors {
        let authors = if part.authors.is_empty() {
            format!("the {} authors", part.name)
        } else {
            part.authors.clone()
        };
        notes.push(format!("Copyright (c) {authors}"));
    }
    if !published_ids.is_empty() {
        notes.push(format!(
            "text as published by the component: {}",
            published_ids.join(", ")
        ));
    }
    own.extend(standard);
    Ok(ComponentTexts::Present { texts: own, notes })
}

/// One rendered block: the components it belongs to, then its exact bytes.
pub type TextBlock = (Vec<String>, Vec<u8>);

pub fn render(root: &Path, parts: &[Component]) -> Result<Vec<u8>, String> {
    Ok(render_mapped(root, parts)?.0)
}

pub fn render_mapped(
    root: &Path,
    parts: &[Component],
) -> Result<(Vec<u8>, Vec<TextBlock>), String> {
    let mut by_text: BTreeMap<Vec<u8>, Vec<String>> = BTreeMap::new();
    let mut annotations = BTreeMap::new();
    let mut unique_bytes = 0;
    for part in parts {
        let part_label = label(&part.name, &part.version, &part.license);
        let (texts, notes) = match component_texts(root, part)? {
            ComponentTexts::Present { texts, notes } => (texts, notes),
            ComponentTexts::Missing { block, .. } => (
                vec![RequiredText {
                    bytes: block.into_bytes(),
                    description: String::new(),
                }],
                Vec::new(),
            ),
        };
        annotations.insert(part_label.clone(), notes);
        for text in texts {
            let len = text.bytes.len() as u64;
            let users = by_text.entry(text.bytes).or_insert_with(|| {
                unique_bytes += len;
                Vec::new()
            });
            if unique_bytes > TEXTS_MAX_BYTES {
                return Err("licence texts exceed the notice size cap".to_string());
            }
            if users.last() != Some(&part_label) {
                users.push(part_label.clone());
            }
        }
    }
    let mut blocks: Vec<TextBlock> = by_text
        .into_iter()
        .map(|(text, users)| (users, text))
        .collect();
    blocks.sort();
    let mut out =
        b"Licence and copyright texts of the third-party components in this program.\n".to_vec();
    out.extend_from_slice("本程式所含第三方元件的授權與著作權文字。\n".as_bytes());
    let divider = format!("\n{}\n", "=".repeat(72));
    for (users, text) in &blocks {
        out.extend_from_slice(divider.as_bytes());
        for user in users {
            out.extend_from_slice(user.as_bytes());
            out.push(b'\n');
            for note in annotations.remove(user).into_iter().flatten() {
                out.extend_from_slice(b"    ");
                out.extend_from_slice(note.as_bytes());
                out.push(b'\n');
            }
        }
        out.push(b'\n');
        out.extend_from_slice(text);
        out.push(b'\n');
        if out.len() as u64 > TEXTS_MAX_BYTES {
            return Err("licence texts exceed the notice size cap".to_string());
        }
    }
    Ok((out, blocks))
}

/// Check the hash of every demanded text for each component, including its
/// own files. Another component's block does not count unless it lists this
/// component too.
pub fn verify_blocks(
    root: &Path,
    parts: &[Component],
    blocks: &[TextBlock],
) -> Vec<(String, Option<String>)> {
    let mut hashes: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (users, bytes) in blocks {
        let hash = crate::notice::sha256_hex(bytes);
        for user in users {
            hashes.entry(user).or_default().insert(hash.clone());
        }
    }
    let mut missing = Vec::new();
    for part in parts {
        let part_label = label(&part.name, &part.version, &part.license);
        match component_texts(root, part) {
            Ok(ComponentTexts::Present { texts, .. }) => {
                let found = hashes.get(part_label.as_str());
                let absent: Vec<_> = texts
                    .into_iter()
                    .filter(|text| {
                        !found.is_some_and(|ids| {
                            ids.contains(&crate::notice::sha256_hex(&text.bytes))
                        })
                    })
                    .map(|text| text.description)
                    .collect();
                if !absent.is_empty() {
                    missing.push((part_label, Some(format!("missing {}", absent.join(", ")))));
                }
            }
            Ok(ComponentTexts::Missing { reason, .. }) => missing.push((part_label, reason)),
            Err(error) => missing.push((part_label, Some(error))),
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(root: &Path, parts: &[Component]) -> Result<(String, Vec<TextBlock>), String> {
        let (bytes, blocks) = render_mapped(root, parts)?;
        Ok((String::from_utf8(bytes).unwrap(), blocks))
    }

    fn pin(path: PathBuf) -> PublishedFile {
        let sha256 = crate::notice::sha256_hex(&std::fs::read(&path).unwrap());
        PublishedFile { path, sha256 }
    }

    fn part(name: &str) -> Component {
        Component {
            name: name.to_string(),
            version: "1.0".to_string(),
            license: "MIT".to_string(),
            authors: String::new(),
            dir: PathBuf::new(),
            texts: None,
            optional: false,
            missing_reason: None,
        }
    }

    fn tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn copy_standard(root: &Path, ids: &[&str]) {
        let standard_dir = root.join("tools/release/license-texts");
        std::fs::create_dir_all(&standard_dir).unwrap();
        for id in ids {
            let entry = lookup_licence(id).unwrap_or_else(|| panic!("unknown test licence {id}"));
            let real = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../tools/release/license-texts/{}", entry.file));
            std::fs::copy(&real, standard_dir.join(entry.file)).unwrap();
        }
    }

    /// A registry crate pinned by Cargo.lock ships its file verbatim, even
    /// when short, and our standard text is added alongside it. For a
    /// vendored table entry, a hash mismatch is refused.
    #[test]
    fn short_file_accepted_when_pinned_and_refused_on_hash_mismatch() {
        let dir = tree("whole");
        let root = dir.join("root");
        copy_standard(&root, &["MIT"]);
        let crate_dir = root.join("pinned-crate-src");
        std::fs::create_dir_all(&crate_dir).unwrap();
        let short_bytes = b"short words, no licence marker at all\n";
        std::fs::write(crate_dir.join("LICENSE"), short_bytes).unwrap();
        let mut pinned = part("pinned-crate");
        pinned.dir = crate_dir;
        let parts = vec![pinned];
        let (rendered, blocks) = mapped(&root, &parts).unwrap();
        assert!(
            rendered.contains("short words, no licence marker at all"),
            "{rendered}"
        );
        assert!(rendered.contains("MIT License"), "{rendered}");
        assert!(verify_blocks(&root, &parts, &blocks).is_empty());

        // When checked against a table hash, a mismatch is refused.
        let mut explicit = part("vendored-crate");
        let path = parts[0].dir.join("LICENSE");
        explicit.texts = Some(vec![pin(path.clone())]);
        let vendored = [explicit];
        let (_, blocks) = mapped(&root, &vendored).unwrap();
        std::fs::write(path, b"changed terms\n").unwrap();
        let err = mapped(&root, &vendored).expect_err("changed licence passed");
        assert!(
            err.contains("LICENSE") && err.contains("sha256 mismatch"),
            "{err}"
        );
        assert!(
            verify_blocks(&root, &vendored, &blocks)
                .iter()
                .any(|(_, reason)| reason
                    .as_deref()
                    .is_some_and(|error| error.contains("sha256 mismatch")))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An empty file beside a good file is refused with its name, both
    /// for explicit text lists and for scanned crate directories.
    #[test]
    fn empty_file_beside_good_file_is_refused_with_its_name() {
        let dir = tree("empty-beside");
        let root = dir.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let good = dir.join("LICENSE-GOOD");
        let empty = dir.join("LICENSE-EMPTY");
        std::fs::write(&good, "the whole licence text\n").unwrap();
        std::fs::write(&empty, "").unwrap();

        let mut explicit = part("explicit-crate");
        explicit.texts = Some(vec![pin(good), pin(empty.clone())]);
        let err = mapped(&root, &[explicit]).expect_err("empty explicit file passed");
        assert!(err.contains("LICENSE-EMPTY"), "{err}");

        let crate_dir = root.join("scan-crate-src");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(crate_dir.join("LICENSE-MIT"), "the whole licence text\n").unwrap();
        std::fs::write(crate_dir.join("COPYING"), "   \n").unwrap();
        let mut scanned = part("scan-crate");
        scanned.dir = crate_dir;
        let err = mapped(&root, &[scanned]).expect_err("empty crate file passed");
        assert!(err.contains("COPYING"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A crate whose licence files are empty gets refused immediately; a
    /// crate with no files at all gets the pinned standard text.
    #[test]
    fn empty_crate_files_are_refused_not_substituted() {
        let dir = tree("crate-empty");
        let root = dir.join("root");
        let crate_dir = root.join("empty-crate-src");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(crate_dir.join("LICENSE"), "").unwrap();
        std::fs::write(crate_dir.join("COPYING"), "../COPYING").unwrap();
        copy_standard(&root, &["MIT"]);
        let mut stub = part("stub-crate");
        stub.dir = crate_dir;
        let failure = mapped(&root, &[stub]).expect_err("empty files substituted");
        assert!(failure.contains("LICENSE"), "{failure}");

        let bare_dir = root.join("bare-crate-src");
        std::fs::create_dir_all(&bare_dir).unwrap();
        let mut bare = part("bare-crate");
        bare.dir = bare_dir;
        bare.authors = "Some Author".to_string();
        let parts = vec![bare];
        let (rendered, blocks) = mapped(&root, &parts).unwrap();
        assert!(rendered.contains("Some Author"), "{rendered}");
        assert!(verify_blocks(&root, &parts, &blocks).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A dangling pointer ships verbatim alongside the standard text for
    /// the first available OR branch.
    #[test]
    fn dangling_pointer_files_pick_one_or_branch_and_name_it() {
        let dir = tree("crate-pointer");
        let root = dir.join("root");
        let crate_dir = root.join("point-crate-src");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(crate_dir.join("LICENSE-MIT"), "../LICENSE-MIT").unwrap();
        std::fs::write(crate_dir.join("LICENSE-APACHE"), "../LICENSE-APACHE").unwrap();
        copy_standard(&root, &["MIT", "Apache-2.0"]);
        let mut stub = part("point-crate");
        stub.dir = crate_dir;
        stub.license = "MIT OR Apache-2.0".to_string();
        let parts = vec![stub];
        let (rendered, blocks) = mapped(&root, &parts).unwrap();
        assert!(rendered.contains("../LICENSE-MIT"), "{rendered}");
        assert!(
            rendered.contains("Selected licence: MIT (from MIT OR Apache-2.0)"),
            "{rendered}"
        );
        assert!(verify_blocks(&root, &parts, &blocks).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every term of an AND must have a text; WITH exceptions are matched
    /// separately, and an untabled ID without a published licence file
    /// refuses with component, version and licence ID.
    #[test]
    fn and_expressions_require_every_licence_and_with_is_exact() {
        let dir = tree("spdx-and");
        let root = dir.join("root");
        copy_standard(&root, &["MIT", "Apache-2.0", "BSD-3-Clause", "Unicode-3.0"]);

        // Source contains ONLY LICENSE-MIT
        // while declaring (MIT OR Apache-2.0) AND Unicode-3.0.
        let mit_only_dir = root.join("mit-only-src");
        std::fs::create_dir_all(&mit_only_dir).unwrap();
        std::fs::write(mit_only_dir.join("LICENSE-MIT"), MIT_TEXT_FOR_TESTS).unwrap();
        let mut demo = part("demo");
        demo.dir = mit_only_dir;
        demo.license = "(MIT OR Apache-2.0) AND Unicode-3.0".to_string();
        let demo_parts = vec![demo];
        let (rendered, blocks) = mapped(&root, &demo_parts).unwrap();
        assert!(rendered.contains("The MIT License"), "{rendered}");
        assert!(rendered.contains("UNICODE LICENSE V3"), "{rendered}");
        assert!(verify_blocks(&root, &demo_parts, &blocks).is_empty());
        // Explicit list with MIT only gets Unicode-3.0 too.
        let mut explicit_demo = part("demo-explicit");
        explicit_demo.texts = Some(vec![pin(root.join("mit-only-src/LICENSE-MIT"))]);
        explicit_demo.license = "(MIT OR Apache-2.0) AND Unicode-3.0".to_string();
        let explicit_parts = vec![explicit_demo];
        let (exp_rendered, exp_blocks) = mapped(&root, &explicit_parts).unwrap();
        assert!(
            exp_rendered.contains("UNICODE LICENSE V3"),
            "{exp_rendered}"
        );
        assert!(verify_blocks(&root, &explicit_parts, &exp_blocks).is_empty());
        // If verify_blocks is handed MIT only (bypassing collect_texts), it fails.
        let only_mit_blocks = vec![(
            vec![label("demo", "1.0", "(MIT OR Apache-2.0) AND Unicode-3.0")],
            MIT_TEXT_FOR_TESTS.as_bytes().to_vec(),
        )];
        let missing = verify_blocks(&root, &demo_parts, &only_mit_blocks);
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(
            missing[0]
                .1
                .as_deref()
                .unwrap_or("")
                .contains("Unicode-3.0"),
            "{missing:?}"
        );

        let bare_both = root.join("both-src");
        std::fs::create_dir_all(&bare_both).unwrap();
        let mut both = part("both-crate");
        both.dir = bare_both;
        both.license = "(MIT OR Apache-2.0) AND BSD-3-Clause".to_string();
        let both_parts = vec![both];
        let (rendered, blocks) = mapped(&root, &both_parts).unwrap();
        assert!(rendered.contains("MIT License"), "{rendered}");
        assert!(rendered.contains("BSD"), "{rendered}");
        assert!(
            rendered.contains(
                "Selected licence: MIT AND BSD-3-Clause (from (MIT OR Apache-2.0) AND BSD-3-Clause)"
            ),
            "{rendered}"
        );
        assert!(verify_blocks(&root, &both_parts, &blocks).is_empty());

        let bare_unknown = root.join("unknown-src");
        std::fs::create_dir_all(&bare_unknown).unwrap();
        let mut unknown = part("mystery-crate");
        unknown.version = "2.3.4".to_string();
        unknown.dir = bare_unknown;
        unknown.license = "(MIT OR Apache-2.0) AND Unknown-9.9".to_string();
        let err = mapped(&root, &[unknown]).expect_err("unknown licence id passed");
        assert!(err.contains("mystery-crate"), "{err}");
        assert!(err.contains("2.3.4"), "{err}");
        assert!(err.contains("Unknown-9.9"), "{err}");

        let bare_with = root.join("with-src");
        std::fs::create_dir_all(&bare_with).unwrap();
        let mut with_exc = part("with-crate");
        with_exc.version = "3.4.5".to_string();
        with_exc.dir = bare_with;
        with_exc.license = "Apache-2.0 WITH Custom-exception".to_string();
        let err = mapped(&root, &[with_exc]).expect_err("WITH substring-matched Apache-2.0");
        assert!(err.contains("with-crate"), "{err}");
        assert!(err.contains("3.4.5"), "{err}");
        assert!(err.contains("Apache-2.0 WITH Custom-exception"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// CRLF line endings are preserved verbatim from the source file.
    #[test]
    fn crlf_line_endings_are_preserved() {
        let dir = tree("crlf");
        let root = dir.join("root");
        copy_standard(&root, &["MIT"]);
        let crate_dir = root.join("crlf-src");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(crate_dir.join("LICENSE"), "line one\r\nline two\r\n").unwrap();
        let mut crlf = part("crlf-crate");
        crlf.dir = crate_dir;
        let rendered = String::from_utf8(render(&root, &[crlf]).unwrap()).unwrap();
        assert!(
            rendered.contains("line one\r\nline two\r\n"),
            "{rendered:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn whole_texts_do_not_stand_in_for_other_licence_members() {
        let root = wefton_testkit::TempDir::new("xtask-notice-cross-licence");
        let root: &Path = root.as_ref();
        copy_standard(
            root,
            &[
                "MIT",
                "ISC",
                "BSD-2-Clause",
                "BSD-3-Clause",
                "LGPL-2.1-or-later",
                "Apache-2.0",
                "LLVM-exception",
            ],
        );
        let standard = |id| {
            std::fs::read(
                root.join(FALLBACK_DIR)
                    .join(lookup_licence(id).unwrap().file),
            )
            .unwrap()
        };
        // The LGPL-3 notice shares its introductory sentence with LGPL-2.1.
        let lgpl3 = b"You may redistribute it under the terms of the GNU Lesser General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.\n";
        let cases = [
            ("MIT", standard("ISC"), "MIT"),
            ("ISC", standard("MIT"), "ISC"),
            ("MIT", standard("MIT").to_ascii_lowercase(), "MIT"),
            (
                "BSD-2-Clause AND BSD-3-Clause",
                standard("BSD-3-Clause"),
                "BSD-2-Clause",
            ),
            (
                "LGPL-2.1-or-later AND LGPL-3.0-or-later",
                lgpl3.to_vec(),
                "LGPL-2.1-or-later",
            ),
            ("Apache-2.0", standard("LLVM-exception"), "Apache-2.0"),
            (
                "Apache-2.0 WITH LLVM-exception",
                standard("LLVM-exception"),
                "Apache-2.0",
            ),
            (
                "Apache-2.0 WITH LLVM-exception",
                standard("Apache-2.0"),
                "LLVM-exception",
            ),
        ];
        let source = root.join("src");
        std::fs::create_dir(&source).unwrap();
        let file = source.join("LICENSE");
        for (licence, published, missing_id) in cases {
            std::fs::write(&file, &published).unwrap();
            let mut demo = part("demo");
            demo.dir = source.clone();
            demo.license = licence.to_string();
            let part_label = label("demo", "1.0", licence);
            for explicit in [false, true] {
                demo.texts = explicit.then(|| vec![pin(file.clone())]);
                let parts = std::slice::from_ref(&demo);
                let (_, blocks) = render_mapped(root, parts).unwrap();
                assert_eq!(blocks.len(), 2, "{licence}, explicit={explicit}");
                let expected = standard(missing_id);
                assert!(blocks.iter().any(|(_, bytes)| *bytes == published));
                assert!(blocks.iter().any(|(_, bytes)| *bytes == expected));
                assert!(verify_blocks(root, parts, &blocks).is_empty());

                let published_only = vec![
                    (vec![part_label.clone()], published.clone()),
                    (vec!["some other component".into()], expected.clone()),
                ];
                let missing = verify_blocks(root, parts, &published_only);
                assert_eq!(missing.len(), 1);
                assert!(missing[0].1.as_ref().unwrap().contains(missing_id));

                let mut altered = published.clone();
                altered.push(b' ');
                let missing = verify_blocks(
                    root,
                    parts,
                    &[
                        (vec![part_label.clone()], altered),
                        (vec![part_label.clone()], expected),
                    ],
                );
                assert_eq!(missing.len(), 1);
                assert!(missing[0].1.as_ref().unwrap().contains("published file"));
            }
        }
    }

    #[test]
    fn selected_or_branch_keeps_every_member_and_shares_standard_bytes() {
        let dir = wefton_testkit::TempDir::new("xtask-notice-shared-standards");
        let root: &Path = dir.as_ref();
        copy_standard(root, &["MIT", "Unicode-3.0", "Apache-2.0"]);
        let mit = std::fs::read_to_string(root.join(FALLBACK_DIR).join("MIT.txt")).unwrap();
        let source = root.join("src");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("LICENSE-MIT"), mit.replace('\n', "\r\n")).unwrap();
        let mut demo = part("demo");
        demo.dir = source;
        demo.license = "(MIT AND Unicode-3.0) OR Apache-2.0".to_string();
        let mut bare = part("bare");
        bare.dir = root.join("bare");
        std::fs::create_dir(&bare.dir).unwrap();
        std::fs::write(
            bare.dir.join("LICENSE-APACHE"),
            std::fs::read(root.join(FALLBACK_DIR).join("Apache-2.0.txt")).unwrap(),
        )
        .unwrap();
        bare.license = demo.license.clone();
        let parts = [demo, bare];
        let (rendered, blocks) = mapped(root, &parts).unwrap();
        let selection =
            "Selected licence: MIT AND Unicode-3.0 (from (MIT AND Unicode-3.0) OR Apache-2.0)";
        assert_eq!(rendered.matches(selection).count(), 2);
        let shared = blocks
            .iter()
            .find(|(_, bytes)| bytes.starts_with(b"UNICODE LICENSE V3"))
            .unwrap();
        assert_eq!(shared.0.len(), 2);
        assert_eq!(rendered.matches("UNICODE LICENSE V3").count(), 1);
        assert_eq!(blocks.len(), 4);
        assert!(verify_blocks(root, &parts, &blocks).is_empty());
    }

    /// Every standard text, whole or refused: cut by its last line,
    /// emptied, or changed by one letter, each is red.
    #[test]
    fn standard_texts_are_compared_whole() {
        let dir = tree("standard-whole");
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/release/license-texts");
        for entry in STANDARD_LICENCES {
            let root = dir.join(entry.file);
            let standard_dir = root.join("tools/release/license-texts");
            std::fs::create_dir_all(&standard_dir).unwrap();
            let bytes = std::fs::read(shipped.join(entry.file)).unwrap();
            assert!(!bytes.is_empty(), "{} standard text is empty", entry.id);
            let mut stub = part(&format!("stub-{}", entry.id));
            stub.license = entry.id.to_string();
            let bare_dir = root.join("bare-crate-src");
            std::fs::create_dir_all(&bare_dir).unwrap();
            stub.dir = bare_dir;
            let parts = vec![stub];
            let render_with = |bytes: &[u8]| {
                std::fs::write(standard_dir.join(entry.file), bytes).unwrap();
                mapped(&root, &parts).map(|_| ())
            };
            render_with(&bytes).unwrap_or_else(|e| panic!("whole {} refused: {e}", entry.id));
            let body = bytes.strip_suffix(b"\n").unwrap_or(bytes.as_slice());
            let cut_at = body
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            assert!(
                render_with(&bytes[..cut_at]).is_err(),
                "cut {} ships",
                entry.id
            );
            assert!(render_with(&[]).is_err(), "emptied {} ships", entry.id);
            let mut changed = bytes.clone();
            let last = changed.len() - 1;
            changed[last] = changed[last].wrapping_add(1);
            assert!(render_with(&changed).is_err(), "changed {} ships", entry.id);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn verify_blocks_names_reasons_placeholders_and_empty_texts() {
        let dir = tree("verify");
        let text_file = dir.join("LICENSE-REAL");
        std::fs::write(&text_file, MIT_TEXT_FOR_TESTS).unwrap();

        let mut real = part("real-crate");
        real.texts = Some(vec![pin(text_file)]);
        let mut reasoned = part("reason-crate");
        reasoned.missing_reason = Some("text not on file".to_string());
        let mut plac = part("absent-crate");
        plac.optional = true;

        let root = dir.join("root");
        copy_standard(&root, &["MIT"]);
        let parts = vec![real, reasoned, plac];
        let (rendered, blocks) = mapped(&root, &parts).unwrap();
        assert!(rendered.contains("WEFTON-LICENSE-SOURCE-MISSING"));
        assert!(rendered.contains("text not on file"));
        let missing = verify_blocks(&root, &parts, &blocks);
        assert_eq!(missing.len(), 2, "{missing:?}");
        assert!(
            missing
                .iter()
                .any(|(l, r)| l == "reason-crate 1.0 (MIT)" && r.is_some())
        );
        assert!(
            missing
                .iter()
                .any(|(l, r)| l == "absent-crate 1.0 (MIT)" && r.is_none())
        );
        let mut ghost_only = part("ghost-crate");
        ghost_only.texts = Some(vec![]);
        let missing_ghost = verify_blocks(&root, &[ghost_only], &blocks);
        assert_eq!(missing_ghost.len(), 1, "{missing_ghost:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_bounded_refuses_oversize_files() {
        let dir = std::env::temp_dir().join(format!("xtask-bounded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.bin");
        std::fs::write(&file, vec![7u8; 100]).unwrap();
        assert!(read_bounded(&file, 99).is_err());
        assert_eq!(read_bounded(&file, 100).unwrap().len(), 100);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

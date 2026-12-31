mod xlsx;
mod xml;

use std::collections::BTreeMap;
use std::io::Read;
use std::time::Instant;

pub(crate) use xml::{
    StreamingXmlScanner, XmlEvent, attr_value, local_name, prefix_name, scan_xml,
};

/// Largest archive accepted whole in memory.
pub(super) const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 8192;
const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_ODF_ENTRY_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOTAL_ENTRY_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;

pub(crate) const CODE_CORRUPT: &str = "office-corrupt";
pub(crate) const CODE_ENCRYPTED: &str = "office-encrypted";
pub(crate) const CODE_TOO_LARGE: &str = "office-too-large";
pub(crate) const CODE_TIMEOUT: &str = "office-timeout";
pub(crate) const CODE_UNSUPPORTED: &str = "office-unsupported-compression";
pub(crate) const CODE_CAP_CELLS: &str = "cap:cells";
pub(crate) const CODE_CAP_SIZE: &str = "cap:size";
pub(crate) const CODE_PANIC: &str = "office-panic";

/// Localized messages for a reason code (EN + zh-TW).
pub(super) fn reason_messages(code: &str) -> (&'static str, &'static str) {
    match code {
        CODE_ENCRYPTED => (
            "Office file is encrypted; skipped.",
            "Office 檔案已加密，已跳過。",
        ),
        CODE_TOO_LARGE => (
            "Office file exceeds the size limit; skipped.",
            "Office 檔案超過大小上限，已跳過。",
        ),
        CODE_TIMEOUT => (
            "Office file extraction timed out; skipped.",
            "Office 檔案萃取逾時，已跳過。",
        ),
        CODE_UNSUPPORTED => (
            "Office file uses an unsupported compression method; skipped.",
            "Office 檔案使用不支援的壓縮方法，已跳過。",
        ),
        CODE_CAP_CELLS => (
            "Office spreadsheet exceeded the 200,000-cell cap; indexed up to the cap.",
            "Office 試算表超過 200,000 格上限；已索引至上限為止。",
        ),
        CODE_CAP_SIZE => (
            "Office document exceeded the size cap; indexed up to the cap.",
            "Office 文件超過大小上限；已索引至上限為止。",
        ),
        CODE_PANIC => (
            "Office parser encountered an internal failure; skipped.",
            "Office 解析器發生內部錯誤，已跳過。",
        ),
        _ => (
            "Office file is corrupt or unreadable; skipped.",
            "Office 檔案損毀或無法讀取，已跳過。",
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Docx,
    Doc,
    Xlsx,
    Xls,
    Pptx,
    Ppt,
    Odt,
    Ods,
    Odp,
}

impl Format {
    pub(super) fn from_path(path: &str) -> Option<Self> {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".docx") {
            Some(Self::Docx)
        } else if lower.ends_with(".doc") {
            Some(Self::Doc)
        } else if lower.ends_with(".xlsx") {
            Some(Self::Xlsx)
        } else if lower.ends_with(".xls") {
            Some(Self::Xls)
        } else if lower.ends_with(".pptx") {
            Some(Self::Pptx)
        } else if lower.ends_with(".ppt") {
            Some(Self::Ppt)
        } else if lower.ends_with(".odt") {
            Some(Self::Odt)
        } else if lower.ends_with(".ods") {
            Some(Self::Ods)
        } else if lower.ends_with(".odp") {
            Some(Self::Odp)
        } else {
            None
        }
    }
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Doc => "doc",
            Self::Xlsx => "xlsx",
            Self::Xls => "xls",
            Self::Pptx => "pptx",
            Self::Ppt => "ppt",
            Self::Odt => "odt",
            Self::Ods => "ods",
            Self::Odp => "odp",
        }
    }
    pub(super) fn is_legacy_binary(self) -> bool {
        matches!(self, Self::Doc | Self::Xls | Self::Ppt)
    }
}

pub(super) struct Section {
    pub heading: String,
    pub text: String,
}

pub(super) struct ExtractOutcome {
    pub sections: Vec<Section>,
    pub cap_reason: Option<&'static str>,
}

pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) method: u16,
    pub(crate) flags: u16,
    pub(crate) crc: u32,
    pub(crate) compressed: usize,
    pub(crate) uncompressed: usize,
    pub(crate) local_offset: usize,
}

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}
fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
        *b.get(at + 2)?,
        *b.get(at + 3)?,
    ]))
}

pub(crate) struct Crc32 {
    table: [u32; 256],
    state: u32,
}

impl Crc32 {
    pub(crate) fn new() -> Self {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        Self {
            table,
            state: 0xffff_ffffu32,
        }
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.state =
                self.table[((self.state ^ u32::from(byte)) & 0xff) as usize] ^ (self.state >> 8);
        }
    }

    pub(crate) fn finalize(self) -> u32 {
        self.state ^ 0xffff_ffff
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut hasher = Crc32::new();
    hasher.update(bytes);
    hasher.finalize()
}

fn parse_central_directory(bytes: &[u8]) -> Result<Vec<Entry>, &'static str> {
    if bytes.len() < 22 {
        return Err(CODE_CORRUPT);
    }
    let window_start = bytes.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    let mut at = bytes.len() - 22;
    loop {
        if bytes[at..at + 4] == [0x50, 0x4b, 0x05, 0x06] {
            eocd = Some(at);
            break;
        }
        if at == window_start {
            break;
        }
        at -= 1;
    }
    let eocd = eocd.ok_or(CODE_CORRUPT)?;
    let disk = u16le(bytes, eocd + 4).ok_or(CODE_CORRUPT)?;
    let cd_disk = u16le(bytes, eocd + 6).ok_or(CODE_CORRUPT)?;
    let count = u16le(bytes, eocd + 10).ok_or(CODE_CORRUPT)?;
    let cd_size = u32le(bytes, eocd + 12).ok_or(CODE_CORRUPT)?;
    let cd_offset = u32le(bytes, eocd + 16).ok_or(CODE_CORRUPT)?;
    if disk != 0 || cd_disk != 0 || count == u16::MAX || cd_size == u32::MAX {
        return Err(CODE_CORRUPT);
    }
    if count as usize > MAX_ENTRIES {
        return Err(CODE_TOO_LARGE);
    }
    let mut pos = cd_offset as usize;
    let cd_end = pos
        .checked_add(cd_size as usize)
        .ok_or(CODE_CORRUPT)?
        .min(bytes.len());
    let mut entries = Vec::new();
    for _ in 0..count {
        if pos + 46 > cd_end || bytes[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(CODE_CORRUPT);
        }
        let flags = u16le(bytes, pos + 8).ok_or(CODE_CORRUPT)?;
        let method = u16le(bytes, pos + 10).ok_or(CODE_CORRUPT)?;
        let crc = u32le(bytes, pos + 16).ok_or(CODE_CORRUPT)?;
        let compressed = u32le(bytes, pos + 20).ok_or(CODE_CORRUPT)?;
        let uncompressed = u32le(bytes, pos + 24).ok_or(CODE_CORRUPT)?;
        let name_len = u16le(bytes, pos + 28).ok_or(CODE_CORRUPT)? as usize;
        let extra_len = u16le(bytes, pos + 30).ok_or(CODE_CORRUPT)? as usize;
        let comment_len = u16le(bytes, pos + 32).ok_or(CODE_CORRUPT)? as usize;
        let local_offset = u32le(bytes, pos + 42).ok_or(CODE_CORRUPT)?;
        if compressed == u32::MAX || uncompressed == u32::MAX || local_offset == u32::MAX {
            return Err(CODE_CORRUPT);
        }
        let name_start = pos + 46;
        let name_end = name_start.checked_add(name_len).ok_or(CODE_CORRUPT)?;
        if name_end > cd_end {
            return Err(CODE_CORRUPT);
        }
        let name = std::str::from_utf8(&bytes[name_start..name_end])
            .map_err(|_| CODE_CORRUPT)?
            .replace('\\', "/");
        entries.push(Entry {
            name,
            method,
            flags,
            crc,
            compressed: compressed as usize,
            uncompressed: uncompressed as usize,
            local_offset: local_offset as usize,
        });
        pos = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

fn entry_payload<'a>(bytes: &'a [u8], entry: &Entry) -> Result<&'a [u8], &'static str> {
    let at = entry.local_offset;
    if at + 30 > bytes.len() || bytes[at..at + 4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err(CODE_CORRUPT);
    }
    let name_len = u16le(bytes, at + 26).ok_or(CODE_CORRUPT)? as usize;
    let extra_len = u16le(bytes, at + 28).ok_or(CODE_CORRUPT)? as usize;
    let data_start = at + 30 + name_len + extra_len;
    let data_end = data_start
        .checked_add(entry.compressed)
        .ok_or(CODE_CORRUPT)?;
    bytes.get(data_start..data_end).ok_or(CODE_CORRUPT)
}

fn inflate_entry(bytes: &[u8], entry: &Entry, deadline: Instant) -> Result<Vec<u8>, &'static str> {
    if entry.uncompressed > MAX_ENTRY_BYTES {
        return Err(CODE_TOO_LARGE);
    }
    let data = entry_payload(bytes, entry)?;
    let mut out: Vec<u8> = Vec::with_capacity(entry.uncompressed.min(MAX_ENTRY_BYTES));
    match entry.method {
        0 => {
            if data.len() > MAX_ENTRY_BYTES {
                return Err(CODE_TOO_LARGE);
            }
            out.extend_from_slice(data);
        }
        8 => {
            let mut decoder = flate2::read::DeflateDecoder::new(data);
            let mut chunk = [0u8; 8192];
            loop {
                if Instant::now() >= deadline {
                    return Err(CODE_TIMEOUT);
                }
                match decoder.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        out.extend_from_slice(&chunk[..n]);
                        if out.len() > MAX_ENTRY_BYTES {
                            return Err(CODE_TOO_LARGE);
                        }
                    }
                    Err(_) => return Err(CODE_CORRUPT),
                }
            }
        }
        _ => return Err(CODE_UNSUPPORTED),
    }
    if out.len() != entry.uncompressed || crc32(&out) != entry.crc {
        return Err(CODE_CORRUPT);
    }
    Ok(out)
}

pub(crate) fn stream_entry_utf8(
    bytes: &[u8],
    entry: &Entry,
    max_bytes: usize,
    deadline: Instant,
    mut on_chunk: impl FnMut(&str) -> Result<bool, &'static str>,
) -> Result<bool, &'static str> {
    let data = entry_payload(bytes, entry)?;
    let mut reader: Box<dyn Read + '_> = match entry.method {
        0 => Box::new(std::io::Cursor::new(data)),
        8 => Box::new(flate2::read::DeflateDecoder::new(data)),
        _ => return Err(CODE_UNSUPPORTED),
    };
    let mut crc = Crc32::new();
    let mut buf = [0u8; 16 * 1024];
    let mut carry = [0u8; 4];
    let mut carry_len = 0usize;
    let mut total_read = 0usize;
    let mut hit_cap = false;
    loop {
        if Instant::now() >= deadline {
            return Err(CODE_TIMEOUT);
        }
        if total_read >= max_bytes {
            let mut probe = [0u8; 1];
            match reader.read(&mut probe) {
                Ok(0) => break,
                Ok(_) => {
                    hit_cap = true;
                    break;
                }
                Err(_) => return Err(CODE_CORRUPT),
            }
        }
        let max_step = (max_bytes - total_read).min(buf.len());
        let n = reader
            .read(&mut buf[..max_step])
            .map_err(|_| CODE_CORRUPT)?;
        if n == 0 {
            break;
        }
        total_read += n;
        crc.update(&buf[..n]);

        let mut slice = &buf[..n];
        let mut combined = [0u8; 16 * 1024 + 4];
        if carry_len > 0 {
            combined[..carry_len].copy_from_slice(&carry[..carry_len]);
            combined[carry_len..carry_len + n].copy_from_slice(slice);
            slice = &combined[..carry_len + n];
            carry_len = 0;
        }
        match std::str::from_utf8(slice) {
            Ok(s) => {
                if !on_chunk(s)? {
                    hit_cap = true;
                    break;
                }
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    let s = std::str::from_utf8(&slice[..valid]).map_err(|_| CODE_CORRUPT)?;
                    if !on_chunk(s)? {
                        hit_cap = true;
                        break;
                    }
                }
                if e.error_len().is_some() {
                    return Err(CODE_CORRUPT);
                }
                let rem = &slice[valid..];
                if rem.len() > carry.len() {
                    return Err(CODE_CORRUPT);
                }
                carry[..rem.len()].copy_from_slice(rem);
                carry_len = rem.len();
            }
        }
    }
    if !hit_cap
        && (carry_len > 0 || total_read != entry.uncompressed || crc.finalize() != entry.crc)
    {
        return Err(CODE_CORRUPT);
    }
    Ok(hit_cap)
}

fn trailing_number(name: &str) -> usize {
    let digits: String = name
        .trim_end_matches(".xml")
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse().unwrap_or(usize::MAX)
}

pub(crate) fn sorted_parts<'a>(entries: &'a [Entry], prefix: &str, suffix: &str) -> Vec<&'a Entry> {
    let mut parts: Vec<&Entry> = entries
        .iter()
        .filter(|e| {
            e.name.starts_with(prefix)
                && e.name.ends_with(suffix)
                && !e.name[prefix.len()..].contains('/')
        })
        .collect();
    parts.sort_by_key(|e| trailing_number(&e.name));
    parts
}

pub(super) struct Sink {
    pub(super) total: usize,
}
impl Sink {
    pub(super) fn push(&mut self, out: &mut String, text: &str) -> Result<(), &'static str> {
        if self.total + text.len() > MAX_TEXT_BYTES {
            return Err(CODE_TOO_LARGE);
        }
        self.total += text.len();
        out.push_str(text);
        Ok(())
    }

    pub(crate) fn remaining(&self) -> usize {
        MAX_TEXT_BYTES.saturating_sub(self.total)
    }

    pub(crate) fn push_capped(&mut self, out: &mut String, text: &str) -> bool {
        if text.len() > self.remaining() {
            return false;
        }
        self.total += text.len();
        out.push_str(text);
        true
    }
}

pub(crate) fn utf8(bytes: &[u8]) -> Result<&str, &'static str> {
    std::str::from_utf8(bytes).map_err(|_| CODE_CORRUPT)
}

pub(crate) fn finish(sections: &mut Vec<Section>, heading: &str, text: &mut String) {
    let trimmed = text.trim_end_matches(['\n', '\t', ' ', '\r']);
    if !trimmed.is_empty() {
        sections.push(Section {
            heading: heading.to_owned(),
            text: trimmed.to_owned(),
        });
    }
    text.clear();
}

fn needed(entries: &[Entry], format: Format) -> Result<Vec<String>, &'static str> {
    let names: Vec<String> = match format {
        Format::Docx => {
            let mut out = vec!["word/document.xml".to_owned()];
            for p in ["word/header", "word/footer"] {
                for e in sorted_parts(entries, p, ".xml") {
                    out.push(e.name.clone());
                }
            }
            out
        }
        Format::Pptx => {
            let mut out = vec![
                "ppt/presentation.xml".to_owned(),
                "ppt/_rels/presentation.xml.rels".to_owned(),
            ];
            let slides: Vec<String> = sorted_parts(entries, "ppt/slides/", ".xml")
                .iter()
                .map(|e| e.name.clone())
                .collect();
            if slides.is_empty() {
                return Err(CODE_CORRUPT);
            }
            out.extend(slides);
            for e in sorted_parts(entries, "ppt/slides/_rels/", ".rels") {
                out.push(e.name.clone());
            }
            for e in sorted_parts(entries, "ppt/notesSlides/", ".xml") {
                out.push(e.name.clone());
            }
            out
        }
        Format::Xlsx => {
            let mut out = vec![
                "xl/workbook.xml".to_owned(),
                "xl/_rels/workbook.xml.rels".to_owned(),
                "xl/sharedStrings.xml".to_owned(),
                "xl/styles.xml".to_owned(),
            ];
            for e in sorted_parts(entries, "xl/worksheets/", ".xml") {
                out.push(e.name.clone());
            }
            out
        }
        Format::Odt | Format::Ods | Format::Odp => vec!["content.xml".to_owned()],
        Format::Doc | Format::Xls | Format::Ppt => Vec::new(),
    };
    Ok(names)
}

pub(super) fn read_bounded_file(
    mut file: std::fs::File,
    deadline: Instant,
) -> Result<Vec<u8>, &'static str> {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err(CODE_TIMEOUT);
        }
        let n = file.read(&mut buf).map_err(|_| CODE_CORRUPT)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > MAX_ARCHIVE_BYTES {
            return Err(CODE_TOO_LARGE);
        }
    }
    Ok(out)
}

/// Extract text sections and any soft cap hit; the error is a stable reason code.
pub(super) fn extract_with_outcome(
    bytes: &[u8],
    format: Format,
    deadline: Instant,
) -> Result<ExtractOutcome, &'static str> {
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(CODE_TOO_LARGE);
    }
    if Instant::now() >= deadline {
        return Err(CODE_TIMEOUT);
    }
    if format.is_legacy_binary() {
        let sections = super::office_md::extract_legacy_binary(bytes, format, deadline)?;
        return Ok(ExtractOutcome {
            sections,
            cap_reason: None,
        });
    }
    let entries = parse_central_directory(bytes)?;
    if matches!(format, Format::Odt | Format::Ods | Format::Odp) {
        let entry = entries
            .iter()
            .find(|e| e.name == "content.xml")
            .ok_or(CODE_CORRUPT)?;
        if entry.flags & 1 != 0 {
            return Err(CODE_ENCRYPTED);
        }
        if entry.method != 0 && entry.method != 8 {
            return Err(CODE_UNSUPPORTED);
        }
        let mut sections: Vec<Section> = Vec::new();
        let mut sink = Sink { total: 0 };
        let cap_reason = super::office_md::extract_odf_stream(
            bytes,
            entry,
            format,
            &mut sections,
            &mut sink,
            deadline,
        )?;
        return Ok(ExtractOutcome {
            sections,
            cap_reason,
        });
    }
    let wanted = needed(&entries, format)?;
    let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0usize;
    for name in &wanted {
        let Some(entry) = entries.iter().find(|e| &e.name == name) else {
            if name == "word/document.xml" {
                return Err(CODE_CORRUPT);
            }
            continue;
        };
        if entry.flags & 1 != 0 {
            return Err(CODE_ENCRYPTED);
        }
        if entry.method != 0 && entry.method != 8 {
            return Err(CODE_UNSUPPORTED);
        }
        if entry.uncompressed > MAX_ENTRY_BYTES {
            return Err(CODE_TOO_LARGE);
        }
        if Instant::now() >= deadline {
            return Err(CODE_TIMEOUT);
        }
        let data = inflate_entry(bytes, entry, deadline)?;
        total += data.len();
        if total > MAX_TOTAL_ENTRY_BYTES {
            return Err(CODE_TOO_LARGE);
        }
        parts.insert(name.clone(), data);
    }
    let mut sections: Vec<Section> = Vec::new();
    let mut sink = Sink { total: 0 };
    let mut cap_reason: Option<&'static str> = None;
    match format {
        Format::Docx => {
            for name in &wanted {
                if let Some(part) = parts.get(name) {
                    super::office_md::extract_docx_markdown(
                        utf8(part)?,
                        name,
                        &mut sections,
                        &mut sink,
                        deadline,
                    )?;
                }
            }
            if sections.is_empty() && parts.contains_key("word/document.xml") {
                sections.push(Section {
                    heading: "word/document.xml".into(),
                    text: String::new(),
                });
            }
        }
        Format::Pptx => {
            let mut slides = xlsx::parse_pptx_slide_order(&parts, deadline)?;
            if slides.is_empty() {
                slides = sorted_parts(&entries, "ppt/slides/", ".xml")
                    .iter()
                    .map(|e| e.name.clone())
                    .collect();
            }
            super::office_md::extract_pptx_slides(
                &parts,
                &slides,
                &mut sections,
                &mut sink,
                deadline,
            )?;
        }
        Format::Xlsx => {
            cap_reason = xlsx::extract_xlsx(&parts, &entries, &mut sections, &mut sink, deadline)?;
        }
        _ => {}
    }
    Ok(ExtractOutcome {
        sections,
        cap_reason,
    })
}

#[cfg(test)]
pub(super) fn extract(
    bytes: &[u8],
    format: Format,
    deadline: Instant,
) -> Result<Vec<Section>, &'static str> {
    extract_with_outcome(bytes, format, deadline).map(|o| o.sections)
}

#[cfg(test)]
#[path = "office/tests.rs"]
mod tests;

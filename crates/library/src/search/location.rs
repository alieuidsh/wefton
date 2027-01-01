//! Use explicit file types and locations as keyword evidence. File extensions
//! are absent from the filename tokens, and a page or a table need not contain
//! the word "page" or "table" anywhere in its text.
use super::{CANDIDATE_LIMIT, ChunkMeta};
use rusqlite::{Connection, OptionalExtension};
use unicode_normalization::UnicodeNormalization;

pub(super) struct Location {
    extensions: &'static [&'static str],
    structural: bool,
    middle: bool,
    number: Option<usize>,
    position_only: bool,
}

impl Location {
    pub fn parse(query: &str) -> Option<Self> {
        if crate::keyword::query_has_filename_shape(query) {
            return None;
        }
        // A format name can touch Chinese text directly, as in PDF第３頁.
        let lower = query.nfkc().collect::<String>().to_lowercase();
        let words: Vec<_> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        // A bare "page 3" or "sheet 2" names its format without saying it.
        let bare_numbered = |label: &str| {
            words
                .windows(2)
                .filter(|pair| pair[0] == label)
                .find_map(|pair| pair[1].parse::<usize>().ok())
        };
        let any = |en: &[&str], zh: &[&str]| {
            en.iter().any(|w| words.contains(w)) || zh.iter().any(|w| lower.contains(w))
        };
        let (extensions, structural): (&[&str], bool) =
            if any(&["pdf"], &[]) || bare_numbered("page").is_some() {
                (&["pdf"], any(&["page", "pages"], &["頁"]))
            } else if any(
                &["spreadsheet", "workbook", "excel", "xlsx", "xls", "ods"],
                &["試算表", "工作表", "電子表格"],
            ) || bare_numbered("sheet").is_some()
            {
                (
                    &["xlsx", "xls", "ods"],
                    any(
                        &["sheet", "row", "rows", "column", "cell"],
                        &["列", "欄", "儲存格"],
                    ),
                )
            } else if any(
                &[
                    "slides",
                    "slide",
                    "presentation",
                    "powerpoint",
                    "pptx",
                    "ppt",
                    "odp",
                ],
                &["簡報", "投影片"],
            ) {
                (
                    &["pptx", "ppt", "odp"],
                    any(
                        &["note", "notes", "speaker", "title", "slide", "slides"],
                        &["頁", "張", "標題", "備忘", "講者"],
                    ),
                )
            } else if any(&["docx", "odt"], &[])
                || lower.contains("word file")
                || lower.contains("word document")
                || lower.contains("word 文件")
            {
                (
                    &["docx", "doc", "odt"],
                    any(
                        &["table", "row", "rows", "column", "cell"],
                        &["表格", "列", "欄", "儲存格"],
                    ),
                )
            } else {
                return None;
            };
        let numbered = matches!(extensions[0], "pdf" | "pptx" | "xlsx");
        let number = if numbered {
            words
                .windows(2)
                .find_map(|pair| match pair[0] {
                    "page" | "slide" => pair[1].parse().ok(),
                    "sheet" if extensions[0] == "xlsx" => pair[1].parse().ok(),
                    _ => None,
                })
                .or_else(|| {
                    lower.split('第').skip(1).find_map(|part| {
                        let part = part.trim_start();
                        let end = part.find(|c: char| !c.is_ascii_digit())?;
                        let suffix = part[end..].trim_start();
                        if suffix.starts_with('頁')
                            || (extensions[0] == "pptx" && suffix.starts_with('張'))
                        {
                            part[..end].parse().ok()
                        } else {
                            None
                        }
                    })
                })
        } else {
            None
        };
        // A bare location has no topic that another page could answer.
        let location_words = ["", "page", "slide", "簡報", "投影片", "頁", "張"];
        let position_only = number.is_some()
            && words.iter().filter(|w| w.parse::<usize>().is_ok()).count() == 1
            && lower
                .split(|c: char| !c.is_alphabetic() || c == '第')
                .all(|word| extensions.contains(&word) || location_words.contains(&word));
        Some(Self {
            extensions,
            structural,
            position_only,
            middle: numbered
                && number.is_none()
                && any(&["middle", "center", "centre"], &["中央", "中間"]),
            number,
        })
    }

    pub fn accepts(&self, path: &str) -> bool {
        path.rsplit_once('.')
            .is_some_and(|(_, ext)| self.extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
    }

    pub fn numbered(&self) -> bool {
        self.number.is_some()
    }

    pub fn position_only(&self) -> bool {
        self.position_only
    }

    pub fn structural(&self) -> bool {
        self.structural
    }

    pub fn permits(&self, path: &str, heading: &str) -> bool {
        !self.position_only || (self.accepts(path) && position(heading) == self.number)
    }

    // An extension is already file evidence. For a topic search, letting
    // the extension dominate the embedding can make unrelated topics look
    // close. Keep it for questions about the structure of the file itself.
    pub fn subject(&self, query: &str) -> Option<String> {
        if self.structural {
            return None;
        }
        let mut removed = false;
        let topic = query
            .split_whitespace()
            .filter(|word| {
                let format = self.extensions.iter().any(|e| word.eq_ignore_ascii_case(e));
                removed |= format;
                !format
            })
            .collect::<Vec<_>>()
            .join(" ");
        (removed && !topic.is_empty()).then_some(topic)
    }

    // The ordinary keyword and vector candidates still cover the rest of
    // each file. Bound the extra lookups even for a collection of large PDFs.
    pub fn candidates(&self, conn: &Connection) -> rusqlite::Result<Vec<(i64, f64)>> {
        let pattern = |i| self.extensions.get(i).map(|ext| format!("%.{ext}"));
        if self.numbered() && self.extensions[0] == "xlsx" {
            // Sheet headings carry names, so count sheets in document
            // order, once per heading even for multi-chunk tables.
            let mut stmt = conn.prepare(
                "SELECT id, path, heading_path FROM chunks
                 WHERE (path LIKE ?1 OR path LIKE ?2 OR path LIKE ?3)
                   AND text <> '' AND json_extract(meta,'$.tier2_reason') IS NOT ?5
                 ORDER BY path, ord LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                (
                    pattern(0),
                    pattern(1),
                    pattern(2),
                    CANDIDATE_LIMIT as i64,
                    super::Tier2Reason::HiddenTextLayer.as_str(),
                ),
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )?;
            let mut extra = Vec::new();
            let mut sheet = 0;
            let mut last_path = String::new();
            let mut last_sheet = String::new();
            for row in rows {
                let (id, path, heading) = row?;
                if path != last_path {
                    sheet = 0;
                    last_path.clone_from(&path);
                }
                if !heading.starts_with("Sheet: ") {
                    continue;
                }
                if sheet == 0 || heading != last_sheet {
                    sheet += 1;
                    last_sheet.clone_from(&heading);
                }
                if Some(sheet) != self.number {
                    continue;
                }
                extra.push((id, if self.structural { 1.25 } else { 0.5 }));
            }
            return Ok(extra);
        }
        // Select the requested position before limiting the extra candidates.
        // For a middle page the target differs per document, so bound the
        // document lookups as well as the total number of rows returned.
        let mut targets = Vec::new();
        if self.middle {
            let mut paths = conn.prepare(
                "SELECT DISTINCT path FROM chunks
                 WHERE path LIKE ?1 OR path LIKE ?2 OR path LIKE ?3
                 ORDER BY path LIMIT ?4",
            )?;
            let mut last = conn.prepare(
                "SELECT substr(heading_path,1,32) FROM chunks WHERE path=?1 ORDER BY ord DESC LIMIT 1",
            )?;
            for row in paths.query_map(
                (pattern(0), pattern(1), pattern(2), CANDIDATE_LIMIT as i64),
                |r| r.get::<_, String>(0),
            )? {
                let path = row?;
                let heading: String = last.query_row([&path], |r| r.get(0))?;
                if let Some(n) = position(&heading) {
                    targets.push((Some(path), Some(n.div_ceil(2))));
                }
            }
        } else {
            targets.push((None, self.number));
        }
        let paths = if self.middle {
            "path = ?1"
        } else {
            "(path LIKE ?1 OR path LIKE ?2 OR path LIKE ?3)"
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM chunks WHERE {paths}
               AND text <> '' AND json_extract(meta,'$.tier2_reason') IS NOT ?5
               AND (?6 IS NULL OR heading_path = ?6 OR heading_path GLOB ?6 || '[: ]*')
             ORDER BY path, ord LIMIT ?4",
        ))?;
        let mut extra = Vec::new();
        for (path, wanted) in targets {
            let prefix = wanted.map(|n| {
                if self.extensions[0] == "pdf" {
                    format!("p.{n}")
                } else {
                    format!("Slide {n}")
                }
            });
            let rows = stmt.query_map(
                (
                    path.or_else(|| pattern(0)),
                    pattern(1),
                    pattern(2),
                    (CANDIDATE_LIMIT - extra.len()) as i64,
                    super::Tier2Reason::HiddenTextLayer.as_str(),
                    prefix,
                ),
                |r| r.get::<_, i64>(0),
            )?;
            let weight = if wanted.is_some() {
                2.0
            } else if self.structural {
                1.25
            } else {
                0.5
            };
            for row in rows {
                extra.push((row?, weight));
            }
            if extra.len() == CANDIDATE_LIMIT {
                break;
            }
        }
        Ok(extra)
    }
}

fn position(heading: &str) -> Option<usize> {
    heading
        .strip_prefix("Slide ")
        .or_else(|| heading.strip_prefix("p."))?
        .split([' ', ':'])
        .next()?
        .parse()
        .ok()
}

// The extractor keeps presenter notes in a separate Markdown section. Only
// join adjacent sections of the very same slide, and only if both fit.
pub(super) fn with_notes(
    conn: &Connection,
    id: i64,
    chunk: &mut ChunkMeta,
) -> rusqlite::Result<()> {
    if !chunk.heading_path.starts_with("Slide ") || position(&chunk.heading_path).is_none() {
        return Ok(());
    }
    let parent = chunk.heading_path.strip_suffix(" > Notes");
    let (offset, other) = match parent {
        Some(heading) => (-1, heading.to_owned()),
        None => (1, format!("{} > Notes", chunk.heading_path)),
    };
    let adjacent = conn
        .query_row(
            "SELECT line_start, line_end, substr(text,1,?5) FROM chunks
             WHERE path=?1 AND ord=(SELECT ord FROM chunks WHERE id=?2)+?3
               AND heading_path=?4 LIMIT 1",
            (
                &chunk.path,
                id,
                offset,
                &other,
                (super::passage::WINDOW + 1) as i64,
            ),
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((start, end, text)) = adjacent
        && chunk.text.len() + text.len() < super::passage::WINDOW
    {
        if parent.is_some() {
            chunk.text = format!("{}\n{}", text.trim_end(), chunk.text);
            chunk.heading_path = other;
            chunk.line_start = start;
        } else {
            chunk.text = format!("{}\n{}", chunk.text.trim_end(), text);
            chunk.line_end = end;
        }
    }
    Ok(())
}

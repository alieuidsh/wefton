//! Use explicit file types and locations as keyword evidence. File extensions
//! are absent from the filename tokens, and a page or a table need not contain
//! the word "page" or "table" anywhere in its text.
use super::{CANDIDATE_LIMIT, ChunkMeta};
use rusqlite::{Connection, OptionalExtension};

pub(super) struct Location {
    extensions: &'static [&'static str],
    structural: bool,
    middle: bool,
    number: Option<usize>,
}

impl Location {
    pub fn parse(query: &str) -> Option<Self> {
        if crate::keyword::query_has_filename_shape(query) {
            return None;
        }
        let lower = query.to_lowercase();
        let words: Vec<_> = lower.split(|c: char| !c.is_alphanumeric()).collect();
        let any = |en: &[&str], zh: &[&str]| {
            en.iter().any(|w| words.contains(w)) || zh.iter().any(|w| lower.contains(w))
        };
        let (extensions, structural): (&[&str], bool) = if any(&["pdf"], &[]) {
            (&["pdf"], any(&["page", "pages"], &["頁"]))
        } else if any(
            &["spreadsheet", "workbook", "excel", "xlsx", "xls", "ods"],
            &["試算表", "工作表", "電子表格"],
        ) {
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
        let number = words.windows(2).find_map(|pair| match pair[0] {
            "page" | "slide" => pair[1].parse().ok(),
            _ => None,
        });
        Some(Self {
            extensions,
            structural,
            middle: any(&["middle", "center", "centre"], &["中央", "中間"]),
            number,
        })
    }

    pub fn accepts(&self, path: &str) -> bool {
        path.rsplit_once('.')
            .is_some_and(|(_, ext)| self.extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
    }

    pub fn structural(&self) -> bool {
        self.structural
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
        // Don't spend the candidate allowance on invisible or empty pages.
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
        let mut last_path = String::new();
        let mut wanted = self.number;
        let mut extra = Vec::new();
        for row in rows {
            let (id, path, heading) = row?;
            if self.middle && path != last_path {
                let last: String = conn.query_row(
                    "SELECT heading_path FROM chunks WHERE path=?1 ORDER BY ord DESC LIMIT 1",
                    [&path],
                    |r| r.get(0),
                )?;
                wanted = position(&last).map(|n| n.div_ceil(2));
                last_path = path;
            }
            let exact = wanted.is_some() && position(&heading) == wanted;
            extra.push((
                id,
                if exact {
                    2.0
                } else if self.structural {
                    1.25
                } else {
                    0.5
                },
            ));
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

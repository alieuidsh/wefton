#[path = "office_md/legacy.rs"]
mod legacy;
#[path = "office_md/odf.rs"]
mod odf;
#[path = "office_md/styles.rs"]
mod styles;

use super::office::{
    CODE_CORRUPT, Section, Sink, XmlEvent, attr_value, local_name, prefix_name, scan_xml,
};
use std::collections::BTreeMap;
use std::time::Instant;

pub(super) use legacy::extract_legacy_binary;
pub(super) use odf::{MAX_SHEET_CELLS, extract_odf_stream};
pub(super) use styles::{format_xlsx_number_with_epoch, parse_xlsx_styles};

pub(crate) fn escape_pipe(cell: &str) -> String {
    cell.trim()
        .replace('|', "\\|")
        .replace(['\r', '\n', '\t'], " ")
}

fn push_pipe_table(
    rows: &[Vec<String>],
    out: &mut String,
    sink: &mut Sink,
) -> Result<(), &'static str> {
    if rows.is_empty() {
        return Ok(());
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return Ok(());
    }
    for (r_idx, row) in rows.iter().enumerate() {
        let mut line = String::from("|");
        for c in 0..cols {
            let val = row.get(c).map(|s| escape_pipe(s)).unwrap_or_default();
            line.push(' ');
            line.push_str(&val);
            line.push_str(" |");
        }
        line.push('\n');
        sink.push(out, &line)?;
        if r_idx == 0 {
            let mut sep = String::from("|");
            for _ in 0..cols {
                sep.push_str(" --- |");
            }
            sep.push('\n');
            sink.push(out, &sep)?;
        }
    }
    Ok(())
}

fn heading_level_from_style(style: &str) -> Option<usize> {
    let lower = style.trim().to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if lower == "subtitle" {
        return Some(2);
    }
    if let Some(rest) = lower
        .strip_prefix("heading")
        .or_else(|| lower.strip_prefix("heading "))
    {
        let digits: String = rest
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(n) = digits.parse::<usize>()
            && (1..=6).contains(&n)
        {
            return Some(n);
        }
    }
    None
}

pub(super) fn extract_docx_markdown(
    xml: &str,
    heading: &str,
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<(), &'static str> {
    let mut out = String::new();
    let mut in_text = 0usize;
    let mut in_tbl = 0usize;
    let mut in_tc = false;
    let mut para_text = String::new();
    let mut para_heading: Option<usize> = None;

    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut prev_vmerge: Vec<String> = Vec::new();
    let mut cell_text = String::new();
    let mut cell_colspan = 1usize;
    let mut cell_vmerge_continue = false;
    let mut cell_vmerge_restart = false;

    scan_xml(xml, deadline, &mut |event| {
        match event {
            XmlEvent::Start { name, attrs } => {
                let p = prefix_name(name);
                let l = local_name(name);
                if p == "w" {
                    match l {
                        "tbl" => {
                            in_tbl += 1;
                            if in_tbl == 1 {
                                table_rows.clear();
                                prev_vmerge.clear();
                            }
                        }
                        "tr" if in_tbl == 1 => {
                            cur_row.clear();
                        }
                        "tc" if in_tbl == 1 => {
                            in_tc = true;
                            cell_text.clear();
                            cell_colspan = 1;
                            cell_vmerge_continue = false;
                            cell_vmerge_restart = false;
                        }
                        "gridSpan" if in_tc => {
                            if let Some(v) =
                                attr_value(attrs, "w:val").or_else(|| attr_value(attrs, "val"))
                                && let Ok(n) = v.parse::<usize>()
                            {
                                cell_colspan = n.clamp(1, 64);
                            }
                        }
                        "vMerge" if in_tc => {
                            let val =
                                attr_value(attrs, "w:val").or_else(|| attr_value(attrs, "val"));
                            if val.as_deref() == Some("restart") {
                                cell_vmerge_restart = true;
                            } else {
                                cell_vmerge_continue = true;
                            }
                        }
                        "p" => {
                            para_text.clear();
                            para_heading = None;
                        }
                        "pStyle" => {
                            if let Some(val) =
                                attr_value(attrs, "w:val").or_else(|| attr_value(attrs, "val"))
                            {
                                para_heading = heading_level_from_style(&val);
                            }
                        }
                        "t" => in_text += 1,
                        "tab" => {
                            if in_tc {
                                cell_text.push(' ');
                            } else {
                                para_text.push(' ');
                            }
                        }
                        "br" | "cr" => {
                            if in_tc {
                                cell_text.push(' ');
                            } else {
                                para_text.push('\n');
                            }
                        }
                        _ => {}
                    }
                }
            }
            XmlEvent::End { name } => {
                let p = prefix_name(name);
                let l = local_name(name);
                if p == "w" {
                    match l {
                        "t" => in_text = in_text.saturating_sub(1),
                        "p" => {
                            if in_tc {
                                if !cell_text.is_empty() && !para_text.trim().is_empty() {
                                    cell_text.push(' ');
                                }
                                cell_text.push_str(para_text.trim());
                            } else {
                                let trimmed = para_text.trim();
                                if !trimmed.is_empty() {
                                    if let Some(level) = para_heading {
                                        let hashes = "#".repeat(level);
                                        sink.push(&mut out, &format!("{hashes} {trimmed}\n"))?;
                                    } else {
                                        sink.push(&mut out, trimmed)?;
                                        sink.push(&mut out, "\n")?;
                                    }
                                }
                            }
                            para_text.clear();
                            para_heading = None;
                        }
                        "tc" if in_tbl == 1 => {
                            in_tc = false;
                            let start_col = cur_row.len();
                            let value = if cell_vmerge_continue && cell_text.trim().is_empty() {
                                prev_vmerge.get(start_col).cloned().unwrap_or_default()
                            } else {
                                cell_text.trim().to_owned()
                            };
                            for offset in 0..cell_colspan {
                                let col = start_col + offset;
                                cur_row.push(value.clone());
                                if prev_vmerge.len() <= col {
                                    prev_vmerge.resize(col + 1, String::new());
                                }
                                if cell_vmerge_restart || !cell_vmerge_continue {
                                    prev_vmerge[col] = value.clone();
                                }
                            }
                            cell_text.clear();
                        }
                        "tr" if in_tbl == 1 => {
                            if !cur_row.is_empty() {
                                table_rows.push(std::mem::take(&mut cur_row));
                            }
                        }
                        "tbl" => {
                            if in_tbl == 1 {
                                push_pipe_table(&table_rows, &mut out, sink)?;
                                table_rows.clear();
                                prev_vmerge.clear();
                            }
                            in_tbl = in_tbl.saturating_sub(1);
                        }
                        _ => {}
                    }
                }
            }
            XmlEvent::Text(t) => {
                if in_text > 0 {
                    para_text.push_str(&t);
                }
            }
        }
        Ok(())
    })?;

    let trimmed = out.trim_end_matches(['\n', '\t', ' ', '\r']);
    if !trimmed.is_empty() {
        sections.push(Section {
            heading: heading.to_owned(),
            text: trimmed.to_owned(),
        });
    }
    Ok(())
}

fn slide_file_number(slide_name: &str) -> Option<usize> {
    let base = slide_name.rsplit('/').next()?;
    let digits: String = base
        .trim_end_matches(".xml")
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse().ok()
}

pub(super) fn extract_pptx_slides(
    parts: &BTreeMap<String, Vec<u8>>,
    slide_names: &[String],
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<(), &'static str> {
    for (idx, slide_name) in slide_names.iter().enumerate() {
        let slide_num = idx + 1;
        let bytes = parts.get(slide_name).ok_or(CODE_CORRUPT)?;
        let xml = std::str::from_utf8(bytes).map_err(|_| CODE_CORRUPT)?;
        let (title, body_lines) = extract_slide_text(xml, deadline)?;
        let heading = if title.is_empty() {
            format!("Slide {slide_num}")
        } else {
            format!("Slide {slide_num}: {title}")
        };
        let mut out = format!("## {heading}\n");
        for line in &body_lines {
            sink.push(&mut out, line)?;
            sink.push(&mut out, "\n")?;
        }
        if let Some(notes_part) = resolve_slide_notes_part(parts, slide_name, deadline)? {
            let notes_bytes = parts.get(&notes_part).ok_or(CODE_CORRUPT)?;
            let notes_xml = std::str::from_utf8(notes_bytes).map_err(|_| CODE_CORRUPT)?;
            let (_, note_lines) = extract_slide_text(notes_xml, deadline)?;
            let note_lines: Vec<String> = note_lines
                .into_iter()
                .filter(|l| !l.trim().is_empty() && l.trim() != slide_num.to_string())
                .collect();
            if !note_lines.is_empty() {
                sink.push(&mut out, "### Notes\n")?;
                for line in note_lines {
                    sink.push(&mut out, &line)?;
                    sink.push(&mut out, "\n")?;
                }
            }
        }
        let trimmed = out.trim_end_matches(['\n', '\t', ' ', '\r']);
        if !trimmed.is_empty() {
            sections.push(Section {
                heading,
                text: trimmed.to_owned(),
            });
        }
    }
    Ok(())
}

fn resolve_slide_notes_part(
    parts: &BTreeMap<String, Vec<u8>>,
    slide_name: &str,
    deadline: Instant,
) -> Result<Option<String>, &'static str> {
    let base = slide_name.rsplit('/').next().ok_or(CODE_CORRUPT)?;
    let rels_name = format!("ppt/slides/_rels/{base}.rels");
    if let Some(rels_bytes) = parts.get(&rels_name) {
        let rels_xml = std::str::from_utf8(rels_bytes).map_err(|_| CODE_CORRUPT)?;
        let mut found: Option<String> = None;
        scan_xml(rels_xml, deadline, &mut |event| {
            if let XmlEvent::Start { name, attrs } = event
                && local_name(name) == "Relationship"
                && let Some(rel_type) = attr_value(attrs, "Type")
                && rel_type.contains("notesSlide")
            {
                let target = attr_value(attrs, "Target").ok_or(CODE_CORRUPT)?;
                let norm = target
                    .trim_start_matches("../")
                    .trim_start_matches('/')
                    .to_owned();
                let full = if norm.starts_with("ppt/") {
                    norm
                } else {
                    format!("ppt/{norm}")
                };
                if !full.starts_with("ppt/notesSlides/") || found.replace(full).is_some() {
                    return Err(CODE_CORRUPT);
                }
            }
            Ok(())
        })?;
        if found.is_some() {
            return Ok(found);
        }
    }
    let Some(file_num) = slide_file_number(slide_name) else {
        return Ok(None);
    };
    let fallback = format!("ppt/notesSlides/notesSlide{file_num}.xml");
    Ok(parts.contains_key(&fallback).then_some(fallback))
}

fn extract_slide_text(xml: &str, deadline: Instant) -> Result<(String, Vec<String>), &'static str> {
    let mut title = String::new();
    let mut lines: Vec<String> = Vec::new();
    let mut in_title_shape = false;
    let mut in_sp = 0usize;
    let mut in_t = 0usize;
    let mut para = String::new();
    scan_xml(xml, deadline, &mut |event| {
        match event {
            XmlEvent::Start { name, attrs } => {
                let p = prefix_name(name);
                let l = local_name(name);
                if p == "p" && l == "sp" {
                    in_sp += 1;
                    in_title_shape = false;
                } else if p == "p" && l == "ph" && in_sp > 0 {
                    if let Some(ph_type) = attr_value(attrs, "type")
                        && matches!(ph_type.as_str(), "title" | "ctrTitle")
                    {
                        in_title_shape = true;
                    }
                } else if p == "a" && l == "p" {
                    para.clear();
                } else if p == "a" && l == "t" {
                    in_t += 1;
                } else if p == "a" && l == "br" {
                    para.push('\n');
                }
            }
            XmlEvent::End { name } => {
                let p = prefix_name(name);
                let l = local_name(name);
                if p == "a" && l == "t" {
                    in_t = in_t.saturating_sub(1);
                } else if p == "a" && l == "p" {
                    let trimmed = para.trim();
                    if !trimmed.is_empty() {
                        if in_title_shape && title.is_empty() {
                            title = trimmed.to_owned();
                        } else {
                            lines.push(trimmed.to_owned());
                        }
                    }
                    para.clear();
                } else if p == "p" && l == "sp" {
                    in_sp = in_sp.saturating_sub(1);
                    if in_sp == 0 {
                        in_title_shape = false;
                    }
                }
            }
            XmlEvent::Text(t) => {
                if in_t > 0 {
                    para.push_str(&t);
                }
            }
        }
        Ok(())
    })?;
    Ok((title, lines))
}

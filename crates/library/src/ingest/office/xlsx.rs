use super::xml::{XmlEvent, attr_value, local_name, scan_xml};
use super::{
    CODE_CAP_CELLS, CODE_CORRUPT, CODE_TOO_LARGE, Entry, Section, Sink, finish, sorted_parts, utf8,
};
use std::collections::BTreeMap;
use std::time::Instant;

const MAX_XLSX_COLS: usize = 16_384;

pub(crate) fn xlsx_col_index(cell_ref: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut saw_letter = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            saw_letter = true;
            let digit = usize::from(b.to_ascii_uppercase() - b'A') + 1;
            col = col.checked_mul(26)?.checked_add(digit)?;
            if col > MAX_XLSX_COLS {
                return None;
            }
        } else {
            break;
        }
    }
    if saw_letter { Some(col - 1) } else { None }
}

pub(crate) fn parse_shared_strings(
    xml: &str,
    deadline: Instant,
) -> Result<Vec<String>, &'static str> {
    let mut strings: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_t = 0usize;
    let mut in_rph = 0usize;
    scan_xml(xml, deadline, &mut |event| {
        match event {
            XmlEvent::Start { name, .. } => {
                let l = local_name(name);
                if l == "rPh" {
                    in_rph += 1;
                } else if l == "t" && in_rph == 0 {
                    in_t += 1;
                }
            }
            XmlEvent::End { name } => {
                let l = local_name(name);
                if l == "rPh" {
                    in_rph = in_rph.saturating_sub(1);
                } else if l == "t" {
                    in_t = in_t.saturating_sub(1);
                } else if l == "si" {
                    strings.push(std::mem::take(&mut current));
                    if strings.len() > 1_000_000 {
                        return Err(CODE_TOO_LARGE);
                    }
                }
            }
            XmlEvent::Text(t) => {
                if in_t > 0 && in_rph == 0 {
                    current.push_str(&t);
                }
            }
        }
        Ok(())
    })?;
    Ok(strings)
}

pub(crate) fn parse_sheet_names(
    xml: &str,
    deadline: Instant,
) -> Result<Vec<(String, String)>, &'static str> {
    let mut sheets = Vec::new();
    scan_xml(xml, deadline, &mut |event| {
        if let XmlEvent::Start { name, attrs } = event
            && local_name(name) == "sheet"
        {
            let sheet_name = attr_value(attrs, "name").ok_or(CODE_CORRUPT)?;
            let rid = attr_value(attrs, "r:id")
                .or_else(|| attr_value(attrs, "id"))
                .ok_or(CODE_CORRUPT)?;
            sheets.push((sheet_name, rid));
        }
        Ok(())
    })?;
    Ok(sheets)
}

pub(crate) fn parse_workbook_date1904(xml: &str, deadline: Instant) -> Result<bool, &'static str> {
    let mut date1904 = false;
    scan_xml(xml, deadline, &mut |event| {
        if let XmlEvent::Start { name, attrs } = event
            && local_name(name) == "workbookPr"
            && let Some(val) = attr_value(attrs, "date1904")
        {
            let v = val.trim().to_ascii_lowercase();
            date1904 = v == "1" || v == "true";
        }
        Ok(())
    })?;
    Ok(date1904)
}

pub(crate) fn parse_relationships(
    xml: &str,
    deadline: Instant,
) -> Result<BTreeMap<String, String>, &'static str> {
    let mut rels = BTreeMap::new();
    scan_xml(xml, deadline, &mut |event| {
        if let XmlEvent::Start { name, attrs } = event
            && local_name(name) == "Relationship"
        {
            let id = attr_value(attrs, "Id").ok_or(CODE_CORRUPT)?;
            let target = attr_value(attrs, "Target").ok_or(CODE_CORRUPT)?;
            if id.is_empty() || target.is_empty() || rels.insert(id, target).is_some() {
                return Err(CODE_CORRUPT);
            }
        }
        Ok(())
    })?;
    Ok(rels)
}

pub(crate) fn parse_pptx_slide_order(
    parts: &BTreeMap<String, Vec<u8>>,
    deadline: Instant,
) -> Result<Vec<String>, &'static str> {
    let Some(pres_bytes) = parts.get("ppt/presentation.xml") else {
        if parts.contains_key("ppt/_rels/presentation.xml.rels") {
            return Err(CODE_CORRUPT);
        }
        return Ok(Vec::new());
    };
    let pres_xml = utf8(pres_bytes)?;
    let rels = parse_relationships(
        utf8(
            parts
                .get("ppt/_rels/presentation.xml.rels")
                .ok_or(CODE_CORRUPT)?,
        )?,
        deadline,
    )?;
    let mut rids = Vec::new();
    scan_xml(pres_xml, deadline, &mut |event| {
        if let XmlEvent::Start { name, attrs } = event
            && local_name(name) == "sldId"
        {
            let rid = attr_value(attrs, "r:id")
                .or_else(|| attr_value(attrs, "id"))
                .ok_or(CODE_CORRUPT)?;
            rids.push(rid);
        }
        Ok(())
    })?;
    if rids.is_empty() {
        return Err(CODE_CORRUPT);
    }
    let mut ordered = Vec::new();
    for rid in rids {
        let target = rels.get(&rid).ok_or(CODE_CORRUPT)?;
        let norm = target.trim_start_matches('/').trim_start_matches("../");
        let full = if norm.starts_with("ppt/") {
            norm.to_owned()
        } else {
            format!("ppt/{norm}")
        };
        if full.starts_with("ppt/slides/") && parts.contains_key(&full) {
            ordered.push(full);
        } else {
            return Err(CODE_CORRUPT);
        }
    }
    Ok(ordered)
}

pub(crate) fn extract_xlsx(
    parts: &BTreeMap<String, Vec<u8>>,
    entries: &[Entry],
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<Option<&'static str>, &'static str> {
    let shared: Vec<String> = match parts.get("xl/sharedStrings.xml") {
        Some(bytes) => parse_shared_strings(utf8(bytes)?, deadline)?,
        None => Vec::new(),
    };
    let styles = match parts.get("xl/styles.xml") {
        Some(bytes) => super::super::office_md::parse_xlsx_styles(utf8(bytes)?, deadline)?,
        None => Default::default(),
    };
    let mut date1904 = false;
    let mut sheet_parts: Vec<(String, String)> = Vec::new();
    if let Some(wb) = parts.get("xl/workbook.xml") {
        let xml = utf8(wb)?;
        date1904 = parse_workbook_date1904(xml, deadline)?;
        let named = parse_sheet_names(xml, deadline)?;
        let rels = parse_relationships(
            utf8(
                parts
                    .get("xl/_rels/workbook.xml.rels")
                    .ok_or(CODE_CORRUPT)?,
            )?,
            deadline,
        )?;
        for (name, rid) in named {
            let target = rels.get(&rid).ok_or(CODE_CORRUPT)?;
            let normalized = if let Some(stripped) = target.strip_prefix('/') {
                stripped.to_owned()
            } else if target.starts_with("xl/") {
                target.clone()
            } else if target.is_empty() {
                String::new()
            } else {
                format!("xl/{target}")
            };
            if normalized.starts_with("xl/worksheets/") && parts.contains_key(&normalized) {
                sheet_parts.push((name, normalized));
            } else {
                return Err(CODE_CORRUPT);
            }
        }
    } else if !parts.contains_key("xl/_rels/workbook.xml.rels") {
        for entry in sorted_parts(entries, "xl/worksheets/", ".xml") {
            sheet_parts.push((entry.name.clone(), entry.name.clone()));
        }
    }
    if sheet_parts.is_empty() {
        return Err(CODE_CORRUPT);
    }
    let mut cap_hit: Option<&'static str> = None;
    for (sheet_name, part) in &sheet_parts {
        let xml = utf8(parts.get(part).ok_or(CODE_CORRUPT)?)?;
        let mut text = format!("## Sheet: {sheet_name}\n");
        let mut row_cells: BTreeMap<usize, String> = BTreeMap::new();
        let mut next_col = 0usize;
        let mut cell_col = 0usize;
        let mut sheet_cells = 0usize;
        let mut sheet_capped = false;
        let mut row_idx = 0usize;
        let mut header_cols = 0usize;
        let mut cell_kind = String::new();
        let mut cell_style: Option<usize> = None;
        let mut cell_text = String::new();
        let mut value_text = String::new();
        let mut in_value = 0usize;
        let mut in_is_t = 0usize;
        let mut in_is = 0usize;
        let mut in_rph = 0usize;
        let mut cell_ref_ok = true;
        scan_xml(xml, deadline, &mut |event| {
            match event {
                XmlEvent::Start { name, attrs } => match local_name(name) {
                    "row" => {
                        row_cells.clear();
                        next_col = 0;
                    }
                    "c" => {
                        if let Some(r) = attr_value(attrs, "r") {
                            if let Some(col) = xlsx_col_index(&r) {
                                cell_col = col;
                                next_col = col + 1;
                                cell_ref_ok = true;
                            } else {
                                cell_ref_ok = false;
                            }
                        } else {
                            cell_col = next_col;
                            next_col = next_col.saturating_add(1);
                            cell_ref_ok = cell_col < MAX_XLSX_COLS;
                        }
                        cell_kind = attr_value(attrs, "t").unwrap_or_default();
                        cell_style = attr_value(attrs, "s").and_then(|s| s.parse::<usize>().ok());
                        cell_text.clear();
                        value_text.clear();
                        in_value = 0;
                        in_is_t = 0;
                        in_is = 0;
                    }
                    "v" => in_value += 1,
                    "is" => in_is += 1,
                    "rPh" => in_rph += 1,
                    "t" if in_is > 0 => in_is_t += 1,
                    _ => {}
                },
                XmlEvent::End { name } => match local_name(name) {
                    "v" => in_value = in_value.saturating_sub(1),
                    "is" => in_is = in_is.saturating_sub(1),
                    "rPh" => in_rph = in_rph.saturating_sub(1),
                    "t" => in_is_t = in_is_t.saturating_sub(1),
                    "c" => {
                        sheet_cells = sheet_cells.saturating_add(1);
                        if sheet_cells > super::super::office_md::MAX_SHEET_CELLS {
                            sheet_capped = true;
                            cap_hit = Some(CODE_CAP_CELLS);
                        }
                        if !sheet_capped && cell_ref_ok {
                            let resolved = if cell_kind == "inlineStr" {
                                std::mem::take(&mut cell_text)
                            } else if cell_kind == "s" {
                                value_text
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| shared.get(i).cloned())
                                    .unwrap_or_default()
                            } else if cell_kind == "str" || cell_kind == "b" {
                                std::mem::take(&mut value_text)
                            } else {
                                let raw = std::mem::take(&mut value_text);
                                super::super::office_md::format_xlsx_number_with_epoch(
                                    &raw, cell_style, &styles, date1904,
                                )
                            };
                            let cleaned: String = resolved
                                .replace('|', "\\|")
                                .chars()
                                .map(|c| {
                                    if c == '\n' || c == '\r' || c == '\t' {
                                        ' '
                                    } else {
                                        c
                                    }
                                })
                                .collect();
                            let trimmed = cleaned.trim();
                            if !trimmed.is_empty() {
                                row_cells.insert(cell_col, trimmed.to_owned());
                            }
                        }
                    }
                    "row" => {
                        if let Some((&last_col, _)) = row_cells.iter().next_back() {
                            let width = (last_col + 1).max(header_cols);
                            let mut line = String::from("|");
                            for col in 0..width {
                                line.push(' ');
                                if let Some(val) = row_cells.get(&col) {
                                    line.push_str(val);
                                }
                                line.push_str(" |");
                            }
                            line.push('\n');
                            sink.push(&mut text, &line)?;
                            if row_idx == 0 {
                                header_cols = width;
                                let mut sep = String::from("|");
                                for _ in 0..width {
                                    sep.push_str(" --- |");
                                }
                                sep.push('\n');
                                sink.push(&mut text, &sep)?;
                            }
                            row_idx += 1;
                        }
                        row_cells.clear();
                    }
                    _ => {}
                },
                XmlEvent::Text(t) => {
                    if in_is_t > 0 && in_rph == 0 {
                        cell_text.push_str(&t);
                    } else if in_value > 0 {
                        value_text.push_str(&t);
                    }
                }
            }
            Ok(())
        })?;
        finish(sections, sheet_name, &mut text);
    }
    Ok(cap_hit)
}

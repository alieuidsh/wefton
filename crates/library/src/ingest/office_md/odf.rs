use super::super::office::{
    CODE_CAP_CELLS, CODE_CAP_SIZE, CODE_CORRUPT, Entry, Format, MAX_ODF_ENTRY_BYTES, Section, Sink,
    StreamingXmlScanner, XmlEvent, attr_value, local_name, prefix_name, stream_entry_utf8,
};
use super::escape_pipe;
use std::cell::Cell;
use std::time::Instant;

pub(crate) const MAX_SHEET_CELLS: usize = 200_000;
const MAX_CELL_TEXT_BYTES: usize = 256 * 1024;
const MAX_PARA_TEXT_BYTES: usize = 1024 * 1024;

pub(crate) fn extract_odf_stream(
    bytes: &[u8],
    entry: &Entry,
    format: Format,
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<Option<&'static str>, &'static str> {
    match format {
        Format::Odt => extract_odt_stream(bytes, entry, sections, sink, deadline),
        Format::Ods => extract_ods_stream(bytes, entry, sections, sink, deadline),
        Format::Odp => extract_odp_stream(bytes, entry, sections, sink, deadline),
        _ => Err(CODE_CORRUPT),
    }
}

fn append_bounded(dst: &mut String, src: &str, max_bytes: usize) -> bool {
    let rem = max_bytes.saturating_sub(dst.len());
    if rem == 0 {
        return false;
    }
    if src.len() <= rem {
        dst.push_str(src);
        true
    } else {
        let mut end = rem;
        while end > 0 && !src.is_char_boundary(end) {
            end -= 1;
        }
        dst.push_str(&src[..end]);
        false
    }
}

fn format_and_push_row(
    cells: &[(usize, String)],
    out: &mut String,
    sink: &mut Sink,
    emit_sep: bool,
) -> Result<usize, ()> {
    let last_non_empty = match cells.iter().rposition(|(_, v)| !v.trim().is_empty()) {
        Some(i) => i,
        None => return Ok(0),
    };
    let mut line = String::from("|");
    let mut col_count = 0usize;
    let rem = sink.remaining();
    for (rep, raw_val) in &cells[..=last_non_empty] {
        let escaped = escape_pipe(raw_val);
        let piece_len = 1 + escaped.len() + 2;
        for _ in 0..*rep {
            if line.len() + piece_len + 1 > rem {
                return Err(());
            }
            line.push(' ');
            line.push_str(&escaped);
            line.push_str(" |");
            col_count += 1;
        }
    }
    line.push('\n');
    if !sink.push_capped(out, &line) {
        return Err(());
    }
    if emit_sep && col_count > 0 {
        let mut sep = String::from("|");
        for _ in 0..col_count {
            if sep.len() + 6 + 1 > sink.remaining() {
                return Err(());
            }
            sep.push_str(" --- |");
        }
        sep.push('\n');
        if !sink.push_capped(out, &sep) {
            return Err(());
        }
    }
    Ok(col_count)
}

fn extract_odt_stream(
    bytes: &[u8],
    entry: &Entry,
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<Option<&'static str>, &'static str> {
    let mut out = String::new();
    let mut in_table = 0usize;
    let mut in_cell = false;
    let mut para = String::new();
    let mut heading_level: Option<usize> = None;

    let mut row_idx = 0usize;
    let mut cur_row: Vec<String> = Vec::new();
    let mut pending_vspan: Vec<(String, usize)> = Vec::new();
    let mut skip_h_covered = 0usize;
    let mut cell_text = String::new();
    let mut cell_colspan = 1usize;
    let mut cell_rowspan = 1usize;
    let mut cell_repeat = 1usize;
    let size_capped = Cell::new(false);
    let mut scanner = StreamingXmlScanner::new(deadline);

    let mut handle = |event: XmlEvent<'_>| -> Result<(), &'static str> {
        match event {
            XmlEvent::Start { name, attrs } => {
                let p = prefix_name(name);
                let l = local_name(name);
                match (p, l) {
                    ("table", "table") => {
                        in_table += 1;
                        if in_table == 1 {
                            row_idx = 0;
                            pending_vspan.clear();
                        }
                    }
                    ("table", "table-row") if in_table == 1 => {
                        cur_row.clear();
                        skip_h_covered = 0;
                    }
                    ("table", "table-cell") if in_table == 1 => {
                        in_cell = true;
                        cell_text.clear();
                        cell_colspan = attr_value(attrs, "table:number-columns-spanned")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 256);
                        cell_rowspan = attr_value(attrs, "table:number-rows-spanned")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 256);
                        cell_repeat = attr_value(attrs, "table:number-columns-repeated")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 1024);
                    }
                    ("table", "covered-table-cell") if in_table == 1 => {
                        let rep = attr_value(attrs, "table:number-columns-repeated")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 1024);
                        for _ in 0..rep {
                            if skip_h_covered > 0 {
                                skip_h_covered -= 1;
                                continue;
                            }
                            let col = cur_row.len();
                            let val = if let Some((text, rem)) = pending_vspan.get_mut(col) {
                                if *rem > 0 {
                                    *rem -= 1;
                                    text.clone()
                                } else {
                                    String::new()
                                }
                            } else {
                                String::new()
                            };
                            cur_row.push(val);
                        }
                    }
                    ("text", "h") => {
                        para.clear();
                        let lvl = attr_value(attrs, "text:outline-level")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 6);
                        heading_level = Some(lvl);
                    }
                    ("text", "p") => {
                        para.clear();
                        heading_level = None;
                    }
                    ("text", "tab") => {
                        let _ = append_bounded(&mut para, "\t", MAX_PARA_TEXT_BYTES);
                    }
                    ("text", "line-break") => {
                        let _ = append_bounded(&mut para, "\n", MAX_PARA_TEXT_BYTES);
                    }
                    ("text", "s") => {
                        let count = attr_value(attrs, "text:c")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 16);
                        let _ = append_bounded(&mut para, &" ".repeat(count), MAX_PARA_TEXT_BYTES);
                    }
                    _ => {}
                }
            }
            XmlEvent::End { name } => {
                let p = prefix_name(name);
                let l = local_name(name);
                match (p, l) {
                    ("text", "h") | ("text", "p") => {
                        let trimmed = para.trim();
                        if in_cell {
                            if !cell_text.is_empty() && !trimmed.is_empty() {
                                let _ = append_bounded(&mut cell_text, " ", MAX_CELL_TEXT_BYTES);
                            }
                            if !append_bounded(&mut cell_text, trimmed, MAX_CELL_TEXT_BYTES) {
                                size_capped.set(true);
                            }
                        } else if !trimmed.is_empty() && !size_capped.get() {
                            let line = if let Some(lvl) = heading_level {
                                format!("{} {trimmed}\n", "#".repeat(lvl))
                            } else {
                                format!("{trimmed}\n")
                            };
                            if !sink.push_capped(&mut out, &line) {
                                size_capped.set(true);
                            }
                        }
                        para.clear();
                        heading_level = None;
                    }
                    ("table", "table-cell") if in_table == 1 => {
                        in_cell = false;
                        let val = cell_text.trim().to_owned();
                        if cell_colspan > 1 {
                            skip_h_covered = skip_h_covered.saturating_add(cell_colspan - 1);
                            for _ in 0..cell_colspan {
                                let col = cur_row.len();
                                cur_row.push(val.clone());
                                if pending_vspan.len() <= col {
                                    pending_vspan.resize(col + 1, (String::new(), 0));
                                }
                                if cell_rowspan > 1 {
                                    pending_vspan[col] = (val.clone(), cell_rowspan - 1);
                                }
                            }
                        } else {
                            for _ in 0..cell_repeat {
                                let col = cur_row.len();
                                cur_row.push(val.clone());
                                if pending_vspan.len() <= col {
                                    pending_vspan.resize(col + 1, (String::new(), 0));
                                }
                                if cell_rowspan > 1 {
                                    pending_vspan[col] = (val.clone(), cell_rowspan - 1);
                                }
                            }
                        }
                        cell_text.clear();
                    }
                    ("table", "table-row") if in_table == 1 => {
                        if !size_capped.get() && cur_row.iter().any(|c| !c.trim().is_empty()) {
                            let cells: Vec<(usize, String)> =
                                cur_row.drain(..).map(|s| (1usize, s)).collect();
                            if format_and_push_row(&cells, &mut out, sink, row_idx == 0).is_err() {
                                size_capped.set(true);
                            } else {
                                row_idx += 1;
                            }
                        } else {
                            cur_row.clear();
                        }
                    }
                    ("table", "table") => {
                        if in_table == 1 {
                            row_idx = 0;
                            pending_vspan.clear();
                        }
                        in_table = in_table.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(t) => {
                if !append_bounded(&mut para, &t, MAX_PARA_TEXT_BYTES) {
                    size_capped.set(true);
                }
            }
        }
        Ok(())
    };

    let hit_entry_cap = stream_entry_utf8(bytes, entry, MAX_ODF_ENTRY_BYTES, deadline, |chunk| {
        if size_capped.get() {
            return Ok(false);
        }
        scanner.push_chunk(chunk, &mut handle)?;
        Ok(!size_capped.get())
    })?;

    if !hit_entry_cap && !size_capped.get() {
        scanner.finish(&mut handle)?;
    }

    let trimmed = out.trim_end_matches(['\n', '\t', ' ', '\r']);
    if !trimmed.is_empty() {
        sections.push(Section {
            heading: String::new(),
            text: trimmed.to_owned(),
        });
    }
    Ok(if hit_entry_cap || size_capped.get() {
        Some(CODE_CAP_SIZE)
    } else {
        None
    })
}

fn extract_ods_stream(
    bytes: &[u8],
    entry: &Entry,
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<Option<&'static str>, &'static str> {
    let mut cap_hit: Option<&'static str> = None;
    let size_capped = Cell::new(false);
    let mut sheet_name = String::new();
    let mut sheet_counter = 0usize;
    let mut sheet_cells = 0usize;
    let mut sheet_capped = false;
    let mut sheet_out = String::new();
    let mut sheet_row_idx = 0usize;
    let mut row_repeat = 1usize;
    let mut row_logical_cells = 0usize;
    let mut cur_row: Vec<(usize, String)> = Vec::new();
    let mut in_cell = false;
    let mut cell_text = String::new();
    let mut cell_repeat = 1usize;
    let mut cell_attr_val: Option<String> = None;
    let mut scanner = StreamingXmlScanner::new(deadline);

    let flush_sheet = |sections: &mut Vec<Section>, name: &str, out: &mut String| {
        let trimmed = out.trim_end_matches(['\n', '\t', ' ', '\r']);
        if !trimmed.is_empty() {
            sections.push(Section {
                heading: name.to_owned(),
                text: trimmed.to_owned(),
            });
        }
        out.clear();
    };

    let mut handle = |event: XmlEvent<'_>| -> Result<(), &'static str> {
        match event {
            XmlEvent::Start { name, attrs } => {
                let p = prefix_name(name);
                let l = local_name(name);
                match (p, l) {
                    ("table", "table") => {
                        sheet_counter += 1;
                        sheet_name = attr_value(attrs, "table:name")
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| format!("Sheet{sheet_counter}"));
                        sheet_cells = 0;
                        sheet_capped = false;
                        sheet_row_idx = 0;
                        sheet_out = format!("## Sheet: {sheet_name}\n");
                    }
                    ("table", "table-row") => {
                        cur_row.clear();
                        row_logical_cells = 0;
                        row_repeat = attr_value(attrs, "table:number-rows-repeated")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .max(1);
                    }
                    ("table", "table-cell") | ("table", "covered-table-cell") => {
                        in_cell = true;
                        cell_text.clear();
                        cell_repeat = attr_value(attrs, "table:number-columns-repeated")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .max(1);
                        cell_attr_val = attr_value(attrs, "office:value");
                    }
                    ("text", "tab" | "line-break" | "s" | "p")
                        if in_cell && !cell_text.is_empty() =>
                    {
                        let fits = append_bounded(&mut cell_text, " ", MAX_CELL_TEXT_BYTES);
                        if !fits {
                            size_capped.set(true);
                            cap_hit.get_or_insert(CODE_CAP_SIZE);
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::End { name } => {
                let p = prefix_name(name);
                let l = local_name(name);
                match (p, l) {
                    ("table", "table-cell") | ("table", "covered-table-cell") => {
                        in_cell = false;
                        row_logical_cells = row_logical_cells.saturating_add(cell_repeat);
                        if !sheet_capped && !size_capped.get() {
                            let val = if !cell_text.trim().is_empty() {
                                cell_text.trim().to_owned()
                            } else {
                                cell_attr_val.take().unwrap_or_default()
                            };
                            cur_row.push((cell_repeat, val));
                        }
                        cell_text.clear();
                        cell_attr_val = None;
                    }
                    ("table", "table-row") => {
                        let cells_this_row = row_logical_cells.max(1);
                        let remaining_cells = MAX_SHEET_CELLS.saturating_sub(sheet_cells);
                        let added = cells_this_row.saturating_mul(row_repeat);
                        let emit_rows = if added > remaining_cells {
                            sheet_capped = true;
                            if cap_hit.is_none() {
                                cap_hit = Some(CODE_CAP_CELLS);
                            }
                            remaining_cells / cells_this_row
                        } else {
                            row_repeat
                        };
                        sheet_cells = sheet_cells.saturating_add(added).min(MAX_SHEET_CELLS + 1);
                        if !size_capped.get() && cur_row.iter().any(|(_, c)| !c.trim().is_empty()) {
                            for _ in 0..emit_rows {
                                if Instant::now() >= deadline {
                                    return Err(super::super::office::CODE_TIMEOUT);
                                }
                                if format_and_push_row(
                                    &cur_row,
                                    &mut sheet_out,
                                    sink,
                                    sheet_row_idx == 0,
                                )
                                .is_err()
                                {
                                    size_capped.set(true);
                                    if cap_hit.is_none() {
                                        cap_hit = Some(CODE_CAP_SIZE);
                                    }
                                    break;
                                }
                                sheet_row_idx += 1;
                            }
                            let residual = remaining_cells - emit_rows * cells_this_row;
                            if emit_rows < row_repeat && residual > 0 && !size_capped.get() {
                                let mut prefix_cells = Vec::new();
                                let mut used = 0usize;
                                for (rep, val) in &cur_row {
                                    if used >= residual {
                                        break;
                                    }
                                    let take = (*rep).min(residual - used);
                                    prefix_cells.push((take, val.clone()));
                                    used += take;
                                }
                                if format_and_push_row(
                                    &prefix_cells,
                                    &mut sheet_out,
                                    sink,
                                    sheet_row_idx == 0,
                                )
                                .is_err()
                                {
                                    size_capped.set(true);
                                    if cap_hit.is_none() {
                                        cap_hit = Some(CODE_CAP_SIZE);
                                    }
                                } else {
                                    sheet_row_idx += 1;
                                }
                            }
                        }
                        cur_row.clear();
                    }
                    ("table", "table") => {
                        flush_sheet(sections, &sheet_name, &mut sheet_out);
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(t) => {
                if in_cell
                    && !size_capped.get()
                    && !append_bounded(&mut cell_text, &t, MAX_CELL_TEXT_BYTES)
                {
                    size_capped.set(true);
                    if cap_hit.is_none() {
                        cap_hit = Some(CODE_CAP_SIZE);
                    }
                }
            }
        }
        Ok(())
    };

    let hit_entry_cap = stream_entry_utf8(bytes, entry, MAX_ODF_ENTRY_BYTES, deadline, |chunk| {
        if size_capped.get() {
            return Ok(false);
        }
        scanner.push_chunk(chunk, &mut handle)?;
        Ok(!size_capped.get())
    })?;

    if !hit_entry_cap && !size_capped.get() {
        scanner.finish(&mut handle)?;
    }
    if !sheet_out.is_empty() && sheet_row_idx > 0 {
        flush_sheet(sections, &sheet_name, &mut sheet_out);
    }
    if hit_entry_cap && cap_hit.is_none() {
        cap_hit = Some(CODE_CAP_SIZE);
    }
    Ok(cap_hit)
}

fn extract_odp_stream(
    bytes: &[u8],
    entry: &Entry,
    sections: &mut Vec<Section>,
    sink: &mut Sink,
    deadline: Instant,
) -> Result<Option<&'static str>, &'static str> {
    let mut slide_num = 0usize;
    let mut slide_name = String::new();
    let mut slide_lines: Vec<String> = Vec::new();
    let mut note_lines: Vec<String> = Vec::new();
    let mut in_notes = false;
    let mut para = String::new();
    let size_capped = Cell::new(false);
    let mut scanner = StreamingXmlScanner::new(deadline);

    let mut handle = |event: XmlEvent<'_>| -> Result<(), &'static str> {
        match event {
            XmlEvent::Start { name, attrs } => {
                let p = prefix_name(name);
                let l = local_name(name);
                match (p, l) {
                    ("draw", "page") => {
                        slide_num += 1;
                        slide_name = attr_value(attrs, "draw:name").unwrap_or_default();
                        slide_lines.clear();
                        note_lines.clear();
                        in_notes = false;
                    }
                    ("presentation", "notes") => in_notes = true,
                    ("text", "p") | ("text", "h") => para.clear(),
                    ("text", "tab" | "s") => {
                        let _ = append_bounded(&mut para, " ", MAX_PARA_TEXT_BYTES);
                    }
                    ("text", "line-break") => {
                        let _ = append_bounded(&mut para, "\n", MAX_PARA_TEXT_BYTES);
                    }
                    _ => {}
                }
            }
            XmlEvent::End { name } => {
                let p = prefix_name(name);
                let l = local_name(name);
                match (p, l) {
                    ("presentation", "notes") => in_notes = false,
                    ("text", "p") | ("text", "h") => {
                        let trimmed = para.trim();
                        if !trimmed.is_empty() && !size_capped.get() {
                            if in_notes {
                                note_lines.push(trimmed.to_owned());
                            } else {
                                slide_lines.push(trimmed.to_owned());
                            }
                        }
                        para.clear();
                    }
                    ("draw", "page") => {
                        let title = if !slide_name.is_empty() {
                            slide_name.clone()
                        } else {
                            slide_lines.first().cloned().unwrap_or_default()
                        };
                        let heading = if title.is_empty() {
                            format!("Slide {slide_num}")
                        } else {
                            format!("Slide {slide_num}: {title}")
                        };
                        let mut out = format!("## {heading}\n");
                        for line in &slide_lines {
                            if !sink.push_capped(&mut out, line)
                                || !sink.push_capped(&mut out, "\n")
                            {
                                size_capped.set(true);
                                break;
                            }
                        }
                        if !size_capped.get() && !note_lines.is_empty() {
                            if !sink.push_capped(&mut out, "### Notes\n") {
                                size_capped.set(true);
                            } else {
                                for line in &note_lines {
                                    if !sink.push_capped(&mut out, line)
                                        || !sink.push_capped(&mut out, "\n")
                                    {
                                        size_capped.set(true);
                                        break;
                                    }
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
                        slide_lines.clear();
                        note_lines.clear();
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(t) => {
                if !append_bounded(&mut para, &t, MAX_PARA_TEXT_BYTES) {
                    size_capped.set(true);
                }
            }
        }
        Ok(())
    };

    let hit_entry_cap = stream_entry_utf8(bytes, entry, MAX_ODF_ENTRY_BYTES, deadline, |chunk| {
        if size_capped.get() {
            return Ok(false);
        }
        scanner.push_chunk(chunk, &mut handle)?;
        Ok(!size_capped.get())
    })?;

    if !hit_entry_cap && !size_capped.get() {
        scanner.finish(&mut handle)?;
    }

    Ok(if hit_entry_cap || size_capped.get() {
        Some(CODE_CAP_SIZE)
    } else {
        None
    })
}

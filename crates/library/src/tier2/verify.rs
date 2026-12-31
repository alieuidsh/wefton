use std::collections::BTreeMap;

fn try_normalize_exact_number(compact: &str) -> Option<String> {
    let (body, pct) = match compact.strip_suffix('%') {
        Some(rest) => (rest.trim(), true),
        None => (compact, false),
    };
    if body.is_empty() {
        return None;
    }
    let (neg, unsigned) = match body.as_bytes().first() {
        Some(b'-') => (true, &body[1..]),
        Some(b'+') => (false, &body[1..]),
        _ => (false, body),
    };
    if unsigned.is_empty() {
        return None;
    }
    let mut dot_seen = false;
    let mut digit_seen = false;
    let mut prev_comma = false;
    let mut int_digits = String::new();
    let mut frac_digits = String::new();
    for (idx, ch) in unsigned.chars().enumerate() {
        match ch {
            '0'..='9' => {
                digit_seen = true;
                prev_comma = false;
                if dot_seen {
                    frac_digits.push(ch);
                } else {
                    int_digits.push(ch);
                }
            }
            ',' => {
                if dot_seen || idx == 0 || prev_comma {
                    return None;
                }
                prev_comma = true;
            }
            '.' => {
                if dot_seen || prev_comma {
                    return None;
                }
                dot_seen = true;
            }
            _ => return None,
        }
    }
    if !digit_seen || prev_comma {
        return None;
    }
    let int_trimmed = int_digits.trim_start_matches('0');
    let int_part = if int_trimmed.is_empty() {
        "0"
    } else {
        int_trimmed
    };
    let frac_part = frac_digits.trim_end_matches('0');
    let is_zero = int_part == "0" && frac_part.is_empty();
    let mut out = String::new();
    if neg && !is_zero {
        out.push('-');
    }
    out.push_str(int_part);
    if !frac_part.is_empty() {
        out.push('.');
        out.push_str(frac_part);
    }
    if pct {
        out.push('%');
    }
    Some(out)
}

pub fn normalize_cell_value(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .replace(['\u{2212}', '\u{2013}', '\u{2014}'], "-")
        .replace('\u{00a0}', " ");
    let compact: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(num) = try_normalize_exact_number(&compact) {
        return num;
    }
    compact.to_ascii_lowercase()
}

fn split_pipe_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    let mut pipe_positions = Vec::new();
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            continue;
        }
        if b == b'|' {
            pipe_positions.push(i);
        }
    }
    if pipe_positions.is_empty() {
        return None;
    }
    let start = if pipe_positions.first() == Some(&0) {
        1
    } else {
        0
    };
    let end = if pipe_positions.last() == Some(&(bytes.len() - 1)) && bytes.len() > start {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    let inner = &trimmed[start..end];
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            cur.push('|');
        } else if ch == '|' {
            cells.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_owned());
    if cells.is_empty() { None } else { Some(cells) }
}

fn is_separator_row(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.contains('-') && t.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
        })
}

fn is_pure_number(raw: &str) -> bool {
    let cleaned = raw
        .trim()
        .replace(['\u{2212}', '\u{2013}', '\u{2014}'], "-")
        .replace('\u{00a0}', " ");
    let compact: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    try_normalize_exact_number(&compact).is_some()
}

fn is_subheader_body_row(row: &[String]) -> bool {
    let first_empty = row
        .first()
        .is_none_or(|c| normalize_cell_value(c).is_empty());
    if !first_empty || row.len() < 2 {
        return false;
    }
    let mut any_non_empty = false;
    for cell in row.iter().skip(1) {
        let norm = normalize_cell_value(cell);
        if norm.is_empty() {
            continue;
        }
        any_non_empty = true;
        if is_pure_number(cell) {
            return false;
        }
    }
    any_non_empty
}

fn build_column_headers(header_rows: &[Vec<String>], col_count: usize) -> (Vec<String>, bool) {
    let mut unreadable = false;
    let row_count = header_rows.len();
    let mut normalized_rows: Vec<Vec<String>> = Vec::with_capacity(row_count);
    for (r_idx, row) in header_rows.iter().enumerate() {
        let mut norms: Vec<String> = (0..col_count)
            .map(|c| {
                let raw = row.get(c).map_or("", String::as_str);
                let n = normalize_cell_value(raw);
                if n.contains("[?]") {
                    unreadable = true;
                }
                n
            })
            .collect();
        if r_idx + 1 < row_count {
            let mut carry = String::new();
            for cell in norms.iter_mut().skip(1) {
                if !cell.is_empty() {
                    carry = cell.clone();
                } else if !carry.is_empty() {
                    *cell = carry.clone();
                }
            }
        }
        normalized_rows.push(norms);
    }

    let mut base_paths: Vec<String> = Vec::with_capacity(col_count);
    for c in 0..col_count {
        let mut parts: Vec<String> = Vec::new();
        for row in &normalized_rows {
            let seg = &row[c];
            if !seg.is_empty() && parts.last() != Some(seg) {
                parts.push(seg.clone());
            }
        }
        let path = if parts.is_empty() {
            format!("col_{c}")
        } else {
            parts.join(" > ")
        };
        base_paths.push(path);
    }

    let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
    for p in &base_paths {
        *totals.entry(p.as_str()).or_insert(0) += 1;
    }
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut disambiguated = Vec::with_capacity(col_count);
    for p in &base_paths {
        let count = *totals.get(p.as_str()).unwrap_or(&1);
        if count > 1 {
            let occ = seen.entry(p.as_str()).and_modify(|n| *n += 1).or_insert(1);
            disambiguated.push(format!("{p}#{occ}"));
        } else {
            disambiguated.push(p.clone());
        }
    }
    (disambiguated, unreadable)
}

fn extract_table_cells_checked(markdown: &str) -> (BTreeMap<(String, String), String>, bool) {
    let mut out = BTreeMap::new();
    let mut ok = !markdown.contains("[?]");
    let lines: Vec<&str> = markdown.lines().collect();
    let mut table_idx = 0usize;
    let mut consumed_until = 0usize;
    let mut i = 0usize;

    while i < lines.len() {
        let Some(sep_cells) = split_pipe_row(lines[i]) else {
            i += 1;
            continue;
        };
        if !is_separator_row(&sep_cells) {
            i += 1;
            continue;
        }
        let mut header_start = i;
        while header_start > consumed_until {
            if let Some(prev_cells) = split_pipe_row(lines[header_start - 1])
                && !is_separator_row(&prev_cells)
            {
                header_start -= 1;
            } else {
                break;
            }
        }
        if header_start == i {
            i += 1;
            continue;
        }
        let mut header_rows: Vec<Vec<String>> = (header_start..i)
            .filter_map(|idx| split_pipe_row(lines[idx]))
            .collect();
        let mut body_rows: Vec<Vec<String>> = Vec::new();
        let mut j = i + 1;
        while j < lines.len() {
            let Some(cells) = split_pipe_row(lines[j]) else {
                break;
            };
            j += 1;
            if is_separator_row(&cells) {
                continue;
            }
            body_rows.push(cells);
        }
        consumed_until = j;
        i = j;

        let mut body_start = 0usize;
        while body_rows.len().saturating_sub(body_start) >= 2
            && is_subheader_body_row(&body_rows[body_start])
        {
            header_rows.push(body_rows[body_start].clone());
            body_start += 1;
        }
        let data_rows = &body_rows[body_start..];
        if data_rows.is_empty() {
            continue;
        }
        let col_count = header_rows
            .iter()
            .chain(data_rows.iter())
            .map(Vec::len)
            .max()
            .unwrap_or(0);
        if col_count == 0 {
            continue;
        }
        table_idx += 1;
        let (headers, header_unreadable) = build_column_headers(&header_rows, col_count);
        if header_unreadable {
            ok = false;
        }

        let mut row_counts: BTreeMap<String, usize> = BTreeMap::new();
        for (r_idx, cells) in data_rows.iter().enumerate() {
            if col_count == 1 {
                let val = normalize_cell_value(cells.first().map_or("", String::as_str));
                if val.contains("[?]") {
                    ok = false;
                }
                let key = (
                    format!("t{table_idx}:row#{}", r_idx + 1),
                    headers[0].clone(),
                );
                out.insert(key, val);
                continue;
            }
            let row_label = normalize_cell_value(cells.first().map_or("", String::as_str));
            if row_label.contains("[?]") {
                ok = false;
            }
            let occ = row_counts
                .entry(row_label.clone())
                .and_modify(|c| *c += 1)
                .or_insert(1);
            let row_key = format!("t{table_idx}:{row_label}#{occ}");
            for (c_idx, col_header) in headers.iter().enumerate().skip(1) {
                let val = normalize_cell_value(cells.get(c_idx).map_or("", String::as_str));
                if val.contains("[?]") {
                    ok = false;
                }
                out.insert((row_key.clone(), col_header.clone()), val);
            }
        }
    }
    (out, ok)
}

pub fn extract_table_cells(markdown: &str) -> BTreeMap<(String, String), String> {
    extract_table_cells_checked(markdown).0
}

pub fn tables_agree(primary: &str, verify: &str) -> bool {
    let (a, ok_a) = extract_table_cells_checked(primary);
    let (b, ok_b) = extract_table_cells_checked(verify);
    if !ok_a || !ok_b || a.is_empty() || b.is_empty() {
        return false;
    }
    a == b
}

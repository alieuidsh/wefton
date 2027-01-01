use super::super::office::{XmlEvent, attr_value, local_name, scan_xml};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Default)]
pub(crate) struct XlsxStyles {
    custom_fmts: BTreeMap<u32, String>,
    xf_num_fmt_ids: Vec<u32>,
}

pub(crate) fn parse_xlsx_styles(xml: &str, deadline: Instant) -> Result<XlsxStyles, &'static str> {
    let mut styles = XlsxStyles::default();
    let mut in_cell_xfs = false;
    scan_xml(xml, deadline, &mut |event| {
        match event {
            XmlEvent::Start { name, attrs } => match local_name(name) {
                "numFmt" => {
                    if let (Some(id_s), Some(code)) = (
                        attr_value(attrs, "numFmtId"),
                        attr_value(attrs, "formatCode"),
                    ) && let Ok(id) = id_s.parse::<u32>()
                    {
                        styles.custom_fmts.insert(id, code);
                    }
                }
                "cellXfs" => in_cell_xfs = true,
                "xf" if in_cell_xfs => {
                    let id = attr_value(attrs, "numFmtId")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(0);
                    styles.xf_num_fmt_ids.push(id);
                }
                _ => {}
            },
            XmlEvent::End { name } => {
                if local_name(name) == "cellXfs" {
                    in_cell_xfs = false;
                }
            }
            XmlEvent::Text(_) => {}
        }
        Ok(())
    })?;
    Ok(styles)
}

fn format_with_commas(rounded: i64) -> String {
    let neg = rounded < 0;
    let digits = rounded.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if neg {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_float_commas(val: f64, decimals: usize) -> String {
    if decimals == 0 {
        return format_with_commas(val.round() as i64);
    }
    let formatted = format!("{:.prec$}", val, prec = decimals);
    let mut parts = formatted.splitn(2, '.');
    let int_part = parts.next().unwrap_or("0");
    let frac_part = parts.next().unwrap_or("");
    let neg = int_part.starts_with('-');
    let digits = int_part.trim_start_matches('-');
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if !frac_part.is_empty() {
        out.push('.');
        out.push_str(frac_part);
    }
    out
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn format_excel_datetime(
    val: f64,
    want_date: bool,
    want_time: bool,
    want_secs: bool,
    date1904: bool,
) -> Option<String> {
    if !val.is_finite() || val < 0.0 || val > 2_958_465.0 {
        return None;
    }
    let whole_days = val.floor() as i64;
    let frac = (val - val.floor()).max(0.0);
    let mut total_secs = (frac * 86_400.0).round() as i64;
    let mut day_adjust = 0i64;
    if total_secs >= 86_400 {
        total_secs -= 86_400;
        day_adjust = 1;
    }
    let date_part = if want_date {
        let serial = whole_days + day_adjust;
        let unix_days = if date1904 {
            serial - 24_107
        } else if serial == 60 {
            return Some("1900-02-29".to_owned());
        } else if serial < 60 {
            serial - 25_568
        } else {
            serial - 25_569
        };
        let (y, m, d) = civil_from_days(unix_days);
        Some(format!("{y:04}-{m:02}-{d:02}"))
    } else {
        None
    };
    let time_part = if want_time {
        let h = total_secs / 3600;
        let m = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        if want_secs {
            Some(format!("{h:02}:{m:02}:{s:02}"))
        } else {
            Some(format!("{h:02}:{m:02}"))
        }
    } else {
        None
    };
    match (date_part, time_part) {
        (Some(d), Some(t)) => Some(format!("{d} {t}")),
        (Some(d), None) => Some(d),
        (None, Some(t)) => Some(t),
        (None, None) => None,
    }
}

// Bracketed units measure the full interval, including whole days. Handle
// them before stripping format modifiers or interpreting "mm" as a month.
fn elapsed_time(days: f64, code: &str) -> Option<String> {
    if !(0.0..=2_958_465.0).contains(&days) {
        return None;
    }
    let lower = code.strip_prefix('[')?.to_ascii_lowercase();
    let (unit, rest) = lower.split_once(']')?;
    let width = unit.len();
    let seconds = (days * 86_400.0).round() as u64;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    Some(match (unit, rest) {
        ("h" | "hh", ":mm:ss") => {
            format!("{hours:0width$}:{:02}:{:02}", minutes % 60, seconds % 60)
        }
        ("h" | "hh", ":mm") => format!("{hours:0width$}:{:02}", minutes % 60),
        ("h" | "hh", "") => format!("{hours:0width$}"),
        ("m" | "mm", ":ss") => format!("{minutes:0width$}:{:02}", seconds % 60),
        ("m" | "mm", "") => format!("{minutes:0width$}"),
        ("s" | "ss", "") => format!("{seconds:0width$}"),
        _ => return None,
    })
}

fn strip_format_literals(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for inner in chars.by_ref() {
                    if inner == '"' {
                        break;
                    }
                }
            }
            '\\' => {
                let _ = chars.next();
            }
            '[' => {
                for inner in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                }
            }
            _ => out.push(c.to_ascii_lowercase()),
        }
    }
    out
}

fn classify_datetime_code(code: &str) -> (bool, bool, bool) {
    let cleaned = strip_format_literals(code);
    if cleaned.contains('%') {
        return (false, false, false);
    }
    let has_year = cleaned.contains('y');
    let has_day = cleaned.contains('d');
    let has_hour = cleaned.contains('h');
    let has_sec = cleaned.contains('s');
    let has_ampm = cleaned.contains("am/pm") || cleaned.contains("a/p");
    let has_min_or_mon = cleaned.contains('m');
    let want_date = has_year || has_day || (has_min_or_mon && !has_hour && !has_sec && !has_ampm);
    let want_time = has_hour || has_sec || has_ampm;
    (want_date, want_time, has_sec)
}

pub(crate) fn format_xlsx_number_with_epoch(
    raw: &str,
    style_idx: Option<usize>,
    styles: &XlsxStyles,
    date1904: bool,
) -> String {
    let Ok(val) = raw.trim().parse::<f64>() else {
        return raw.to_owned();
    };
    let Some(idx) = style_idx else {
        return raw.to_owned();
    };
    let Some(&num_fmt_id) = styles.xf_num_fmt_ids.get(idx) else {
        return raw.to_owned();
    };
    let builtin_code = match num_fmt_id {
        1 => Some("0"),
        2 => Some("0.00"),
        3 => Some("#,##0"),
        4 => Some("#,##0.00"),
        9 => Some("0%"),
        10 => Some("0.00%"),
        14 => Some("yyyy-mm-dd"),
        15 => Some("d-mmm-yy"),
        16 => Some("d-mmm"),
        17 => Some("mmm-yy"),
        18 => Some("h:mm AM/PM"),
        19 => Some("h:mm:ss AM/PM"),
        20 => Some("h:mm"),
        21 => Some("h:mm:ss"),
        22 => Some("yyyy-mm-dd h:mm"),
        45 => Some("h:mm:ss"),
        46 => Some("[h]:mm:ss"),
        47 => Some("mm:ss.0"),
        _ => None,
    };
    let code = builtin_code.or_else(|| styles.custom_fmts.get(&num_fmt_id).map(String::as_str));
    let Some(code) = code else {
        return raw.to_owned();
    };
    let primary = code.split(';').next().unwrap_or(code).trim();
    if let Some(elapsed) = elapsed_time(val, primary) {
        return elapsed;
    }
    if matches!(num_fmt_id, 14..=17) {
        if let Some(s) = format_excel_datetime(val, true, false, false, date1904) {
            return s;
        }
    } else if matches!(num_fmt_id, 18 | 20) {
        if let Some(s) = format_excel_datetime(val, false, true, false, date1904) {
            return s;
        }
    } else if matches!(num_fmt_id, 19 | 21 | 45..=47) {
        if let Some(s) = format_excel_datetime(val, false, true, true, date1904) {
            return s;
        }
    } else if num_fmt_id == 22 {
        if let Some(s) = format_excel_datetime(val, true, true, false, date1904) {
            return s;
        }
    } else {
        let (want_date, want_time, want_secs) = classify_datetime_code(primary);
        if (want_date || want_time)
            && let Some(s) = format_excel_datetime(val, want_date, want_time, want_secs, date1904)
        {
            return s;
        }
    }
    if primary.contains('%') {
        let pct = val * 100.0;
        let decimals = primary
            .split('.')
            .nth(1)
            .map(|f| f.chars().take_while(|c| *c == '0' || *c == '#').count())
            .unwrap_or(0);
        return format!("{:.prec$}%", pct, prec = decimals);
    }
    let has_comma = primary.contains(',');
    let decimals = primary
        .split('.')
        .nth(1)
        .map(|f| f.chars().take_while(|c| *c == '0' || *c == '#').count())
        .unwrap_or(0);
    if has_comma {
        format_float_commas(val, decimals)
    } else if primary.contains('0') {
        format!("{:.prec$}", val, prec = decimals)
    } else {
        raw.to_owned()
    }
}

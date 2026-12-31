use crate::tokenise::tokenise;
use crate::{Lang, RefRange, Reference, Resolution, SourceSet, messages};

fn byte_counts(bytes: &[u8], first: u64, last: u64) -> (usize, usize, usize) {
    let start = usize::try_from(first)
        .unwrap_or(bytes.len())
        .min(bytes.len());
    let end = usize::try_from(last.saturating_add(1))
        .unwrap_or(bytes.len())
        .min(bytes.len());
    let line_start = bytes
        .get(..start)
        .and_then(|prefix| prefix.iter().rposition(|b| *b == b'\n'))
        .map_or(0, |i| i.saturating_add(1));
    let line_end = bytes
        .get(start..)
        .and_then(|tail| tail.iter().position(|b| *b == b'\n'))
        .map_or(bytes.len(), |i| start.saturating_add(i));
    (
        start.saturating_sub(line_start),
        line_end.saturating_sub(end),
        line_end.saturating_sub(line_start),
    )
}

pub(crate) fn minimal(sources: &SourceSet, reference: &Reference, lang: Lang) -> String {
    let Some(source) = sources.get(&reference.id) else {
        return messages::line_cut(lang, 1);
    };
    let Resolution::Bytes(resolved) = sources.resolve(reference) else {
        return messages::line_cut(lang, 1);
    };
    match reference.range {
        Some(RefRange::Bytes { first, last }) => {
            let (_, _, whole) = byte_counts(source.bytes(), first, last);
            messages::byte_cut(lang, whole)
        }
        _ => messages::line_cut(
            lang,
            resolved.bytes.split_inclusive(|b| *b == b'\n').count(),
        ),
    }
}

fn append(output: &mut String, text: &str, allowance: usize) -> bool {
    if output.len().saturating_add(text.len()) > allowance {
        return false;
    }
    output.push_str(text);
    true
}

fn unit_text(bytes: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if !bytes.ends_with(b"\n") {
        text.push('\n');
    }
    text
}

fn append_unit(output: &mut String, bytes: &[u8], allowance: usize) -> bool {
    let extra_lf = usize::from(!bytes.ends_with(b"\n"));
    if output
        .len()
        .saturating_add(bytes.len())
        .saturating_add(extra_lf)
        > allowance
    {
        return false;
    }
    append(output, &unit_text(bytes), allowance)
}

fn line_cut(output: &mut String, count: usize, lang: Lang, allowance: usize) -> bool {
    count == 0 || append(output, &messages::line_cut(lang, count), allowance)
}

fn byte_piece(
    source: &[u8],
    piece: &[u8],
    first: u64,
    last: u64,
    lang: Lang,
    allowance: usize,
) -> Option<String> {
    let (before, after, _) = byte_counts(source, first, last);
    let mut output = String::new();
    if before > 0 && !append(&mut output, &messages::byte_cut(lang, before), allowance) {
        return None;
    }
    if !append_unit(&mut output, piece, allowance)
        || !append(&mut output, &messages::byte_cut(lang, after), allowance)
    {
        return None;
    }
    Some(output)
}

fn line_window(
    lines: &[&[u8]],
    matched: &[usize],
    context: usize,
    lang: Lang,
    allowance: usize,
) -> Option<String> {
    let mut output = String::new();
    let mut previous = 0_usize;
    let mut best = None;
    'windows: for &unit in matched {
        let start = unit.saturating_sub(context);
        let end = unit
            .saturating_add(context)
            .saturating_add(1)
            .min(lines.len());
        if !line_cut(&mut output, start.saturating_sub(previous), lang, allowance) {
            break;
        }
        let from = start.max(previous);
        for line in lines.iter().skip(from).take(end.saturating_sub(from)) {
            if !append_unit(&mut output, line, allowance) {
                break 'windows;
            }
        }
        previous = previous.max(end);
        let trailing = lines.len().saturating_sub(previous);
        let marker = if trailing == 0 {
            String::new()
        } else {
            messages::line_cut(lang, trailing)
        };
        if output.len().saturating_add(marker.len()) <= allowance {
            best = Some((output.len(), marker));
        }
    }
    let (prefix_len, trailing) = best?;
    output.truncate(prefix_len);
    output.push_str(&trailing);
    Some(output)
}

fn line_candidates(bytes: &[u8], terms: &[String], lang: Lang, allowance: usize) -> Option<String> {
    let lines: Vec<&[u8]> = bytes.split_inclusive(|b| *b == b'\n').collect();
    let matched: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            tokenise(&String::from_utf8_lossy(line))
                .iter()
                .any(|token| terms.contains(token))
                .then_some(i)
        })
        .collect();
    for context in [1_usize, 0] {
        if let Some(result) = line_window(&lines, &matched, context, lang, allowance) {
            return Some(result);
        }
    }
    None
}

pub(crate) fn choose(
    sources: &SourceSet,
    reference: &Reference,
    terms: &[String],
    lang: Lang,
    allowance: usize,
    minimal: String,
) -> String {
    let Some(source) = sources.get(&reference.id) else {
        return minimal;
    };
    let Resolution::Bytes(resolved) = sources.resolve(reference) else {
        return minimal;
    };
    let candidate = match reference.range {
        Some(RefRange::Bytes { first, last }) => {
            byte_piece(source.bytes(), resolved.bytes, first, last, lang, allowance)
        }
        _ => line_candidates(resolved.bytes, terms, lang, allowance),
    };
    candidate.unwrap_or(minimal)
}

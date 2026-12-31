use super::{
    Ext, Hit, MASK, bare_char, bearer_at, bearer_char, boundary, end_at, has_at, key_prefix_at,
    next_holds, pass_class, run_ends, scheme_class, user_class, userinfo_at,
};

fn prev_boundary(c: &[char]) -> Vec<usize> {
    let mut prev = vec![usize::MAX; c.len() + 1];
    let mut last = usize::MAX;
    for (i, slot) in prev.iter_mut().enumerate().take(c.len()) {
        if boundary(c, i) {
            last = i;
        }
        *slot = last;
    }

    prev[c.len()] = if boundary(c, c.len()) { c.len() } else { last };
    prev
}

/// Closed set of ordinary status words used after a key in our messages.
fn prose_after_key(c: &[char], v: usize, ba: &[usize]) -> bool {
    let end = end_at(ba, v);
    let word: String = c[v..end].iter().collect();
    matches!(
        word.as_str(),
        "run"
            | "expired"
            | "use"
            | "missing"
            | "required"
            | "invalid"
            | "not"
            | "is"
            | "was"
            | "none"
            | "unset"
    )
}

fn keyed_at(
    c: &[char],
    i: usize,
    dq: &[usize],
    sq: &[usize],
    ba: &[usize],
) -> Option<(usize, String, Ext)> {
    let v = key_prefix_at(c, i)?;
    if prose_after_key(c, v, ba) {
        return None;
    }
    let (end, ext): (usize, Ext) = match c.get(v) {
        Some(q @ ('"' | '\'')) => {
            let a = if *q == '"' { dq[v + 1] } else { sq[v + 1] };
            if a == c.len() {
                return None;
            }
            (a + 1, None)
        }
        _ => (Some(end_at(ba, v)).filter(|e| *e > v)?, Some(bare_char)),
    };
    let value: String = c[v..end].iter().collect();
    let kept = if value == "[redacted]" {
        value
    } else {
        MASK.to_string()
    };
    Some((
        end,
        format!("{}{kept}", c[i..v].iter().collect::<String>()),
        ext,
    ))
}

fn shape_at(
    c: &[char],
    i: usize,
    shape: &Shape,
    index: &mut Option<(Vec<usize>, Vec<usize>)>,
) -> Option<usize> {
    if !matches!(
        c.get(i),
        Some('g' | 's' | 'x' | 'e' | 'v' | 'A' | 'h' | 'n')
    ) {
        return None;
    }
    if !boundary(c, i) {
        return None;
    }
    let (prefixes, class, mins) = shape;
    let p = prefixes.iter().find(|p| has_at(c, i, p, false))?;
    // Most input never matches a prefix. Build both linear lookups only
    // on the first candidate, then reuse them for the rest of this pass.
    let (ends, prevb) = index.get_or_insert_with(|| (run_ends(c, *class), prev_boundary(c)));
    let mut start = i + p.len();
    for (n, min) in mins.iter().enumerate() {
        let end = end_at(ends, start);
        if n + 1 < mins.len() {
            (end >= start + min && c.get(end) == Some(&'.')).then_some(())?;
            start = end + 1;
        } else if prevb[end] != usize::MAX && prevb[end] >= start + min {
            return Some(prevb[end]);
        } else {
            return None;
        }
    }
    None
}

fn alnum(x: char) -> bool {
    x.is_ascii_alphanumeric()
}
fn alnum_(x: char) -> bool {
    x.is_ascii_alphanumeric() || x == '_'
}
fn alnum_dash(x: char) -> bool {
    x.is_ascii_alphanumeric() || x == '-'
}
fn alnum_dash_(x: char) -> bool {
    x.is_ascii_alphanumeric() || x == '_' || x == '-'
}

type Shape = (&'static [&'static str], fn(char) -> bool, &'static [usize]);
const SHAPES: [Shape; 7] = [
    (&["ghp_", "gho_", "ghu_", "ghs_", "ghr_"], alnum, &[20]),
    (&["github_pat_"], alnum_, &[20]),
    (&["sk-"], alnum_dash_, &[16]),
    (
        &["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"],
        alnum_dash,
        &[10],
    ),
    (&["eyJ"], alnum_dash_, &[8, 8, 8]),
    (&["v1."], alnum_dash_, &[16, 16]),
    (&["AIza", "xai-", "hf_", "npm_"], alnum_dash_, &[16]),
];

fn akia_at(c: &[char], i: usize) -> Option<usize> {
    let ok = boundary(c, i) && has_at(c, i, "AKIA", false) && i + 20 <= c.len();
    let ok = ok
        && c[i + 4..i + 20]
            .iter()
            .all(|x| x.is_ascii_digit() || x.is_ascii_uppercase());
    (ok && boundary(c, i + 20)).then_some(i + 20)
}

fn pass(
    text: &mut (Vec<char>, Vec<(usize, usize)>),
    hits: &mut Vec<Hit>,
    id: u8,
    mut matcher: impl FnMut(&[char], usize) -> Option<(usize, String, Ext)>,
) {
    let (c, span) = (&text.0, &text.1);
    let mut out = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut spanned = false;
    let mut i = 0;
    while i < c.len() {
        match matcher(c, i) {
            Some((end, replacement, ext)) if end > i => {
                let (start, stop) = (span[i].0, span[end - 1].1);
                let ext = if end == c.len() { ext } else { None };
                hits.push(Hit {
                    pass: id,
                    start,
                    end: stop,
                    ext,
                });
                if !spanned {
                    spanned = true;
                    out.reserve(c.len());
                    out.extend_from_slice(&c[..i]);
                    spans.reserve(c.len());
                    spans.extend_from_slice(&span[..i]);
                }
                for x in replacement.chars() {
                    out.push(x);
                    spans.push((start, stop));
                }
                i = end;
            }
            _ => {
                if spanned {
                    out.push(c[i]);
                    spans.push(span[i]);
                }
                i += 1;
            }
        }
    }
    if spanned {
        *text = (out, spans);
    }
}

pub(super) fn patterns(text: &[char]) -> (String, Vec<Hit>) {
    let mut t = (text.to_vec(), (0..text.len()).map(|k| (k, k + 1)).collect());
    let mut hits = Vec::new();
    let ext = |f: fn(char) -> bool| -> Ext { Some(f) };

    pass(&mut t, &mut hits, 1, |c, i| {
        bearer_at(c, i).map(|(e, r)| (e, r, ext(bearer_char)))
    });

    if t.0.contains(&':') {
        let sc = run_ends(&t.0, scheme_class);
        let us = run_ends(&t.0, user_class);
        let pw = run_ends(&t.0, pass_class);
        pass(&mut t, &mut hits, 2, |c, i| {
            userinfo_at(c, i, &sc, &us, &pw).map(|(e, r)| (e, r, None))
        });
    }
    if t.0.contains(&':') || t.0.contains(&'=') {
        let dq = next_holds(&t.0, '"');
        let sq = next_holds(&t.0, '\'');
        let ba = run_ends(&t.0, bare_char);
        pass(&mut t, &mut hits, 3, |c, i| keyed_at(c, i, &dq, &sq, &ba));
    }
    for (n, shape) in SHAPES.iter().enumerate() {
        // A replacement can change the boundaries for the next shape.
        let mut index = None;
        pass(&mut t, &mut hits, 4, |c, i| {
            shape_at(c, i, shape, &mut index).map(|e| (e, MASK.to_string(), ext(shape.1)))
        });
        if n == 3 {
            pass(&mut t, &mut hits, 4, |c, i| {
                akia_at(c, i).map(|e| (e, MASK.to_string(), None))
            });
        }
    }
    (t.0.into_iter().collect(), hits)
}

pub mod data_rule;
pub mod dead_ends;
pub mod layers;

use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rights {
    pub fs: String,
    pub workspace: String,
    pub network: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MustReadKind {
    Task,
    SpecFile,
    Diff,
    PreviousVerdict,
}

impl MustReadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::SpecFile => "spec",
            Self::Diff => "diff",
            Self::PreviousVerdict => "previous_verdict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MustRead {
    pub kind: MustReadKind,
    pub label: String,
    pub body: String,
    pub rest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexItem {
    pub path: String,
    pub kind_label: String,
    pub bytes: Option<u64>,
}

#[derive(Clone)]
pub struct PackInput {
    pub role: String,
    pub project_id: String,
    pub agent_id: String,
    pub rights: Rights,
    pub fields: Vec<(String, String)>,

    pub dead_ends: Option<String>,
    pub must_read: Vec<MustRead>,
    pub required: Vec<MustReadKind>,
    pub index: Vec<IndexItem>,
    pub inline_cap_chars: usize,
    pub pack_ceiling_bytes: usize,
}

pub const DEFAULT_INLINE_CAP_CHARS: usize = 8000;

pub const DEFAULT_PACK_CEILING_BYTES: usize = 49152;

pub const DEMOTED_HEAD_CHARS: usize = 512;

/// Prefix of the last-resort ceiling marker emitted when a rendered pack
/// still exceeds `pack_ceiling_bytes` after demoting, trimming the index,
/// and collapsing all must-read bodies.
pub const CEILING_MARKER_PREFIX: &str = "... pack truncated at ceiling (";

pub fn is_spec_path(path: &str) -> bool {
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let mut last = None;
    let mut dirs = Vec::new();
    for part in parts.by_ref() {
        if let Some(previous) = last.replace(part) {
            dirs.push(previous);
        }
    }
    let file = match last {
        Some(file) => file,
        None => return false,
    };
    if file
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("spec"))
    {
        return true;
    }
    dirs.iter().any(|dir| *dir == "spec" || *dir == "specs")
}

pub fn validate_tiers(input: &PackInput, required: &[MustReadKind]) -> Result<(), MustReadKind> {
    let inline: BTreeSet<MustReadKind> = input.must_read.iter().map(|part| part.kind).collect();
    for kind in required {
        match kind {
            MustReadKind::SpecFile => {
                if !inline.contains(kind) {
                    return Err(*kind);
                }
                let rest: BTreeSet<&str> = input
                    .must_read
                    .iter()
                    .filter(|part| part.kind == *kind)
                    .filter_map(|part| part.rest.as_deref())
                    .collect();
                if input
                    .index
                    .iter()
                    .filter(|item| is_spec_path(&item.path))
                    .any(|item| !rest.contains(item.path.as_str()))
                {
                    return Err(*kind);
                }
            }
            _ => {
                if !inline.contains(kind) {
                    return Err(*kind);
                }
            }
        }
    }
    Ok(())
}

pub fn rights_of(role: &str) -> Rights {
    let workspace = match role {
        "worker" | "engineer" => "own writable worktree",
        "reviewer" => "one disposable copy wiped after verdict",
        _ => "none",
    };
    Rights {
        fs: if role == "dispatcher" {
            "own dispatch pack read-only"
        } else {
            "host read-only"
        }
        .into(),
        workspace: workspace.into(),
        network: match role {
            "worker" | "engineer" | "reviewer" | "researcher" | "integrator" | "dispatcher" => "on",
            _ => "off",
        }
        .into(),
    }
}

fn prefix(s: &str, cap: usize) -> &str {
    let mut end = s.len().min(cap);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn head_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((index, _)) => &s[..index],
        None => s,
    }
}

fn scalar_count(s: &str) -> usize {
    s.chars().count()
}

fn truncation_line(shown: usize, total: usize, rest: Option<&str>) -> String {
    format!(
        "... truncated: {shown}/{total} chars; rest at {}",
        rest.unwrap_or("rest not stored")
    )
}

fn render_collapsed(part: &MustRead) -> String {
    format!(
        "{}: rest at {}",
        part.kind.as_str(),
        part.rest.as_deref().unwrap_or("rest not stored")
    )
}

/// Importance order for shortening must-read bodies under `pack_ceiling_bytes`.
/// Lower ranks are demoted and collapsed first so the reviewer always keeps
/// prior verdict / open findings and task instructions longest, while large
/// diffs and spec files (always readable from disk or git) yield first.
fn must_read_rank(kind: MustReadKind) -> u8 {
    match kind {
        MustReadKind::Diff => 0,
        MustReadKind::SpecFile => 1,
        MustReadKind::PreviousVerdict => 2,
        MustReadKind::Task => 3,
    }
}

fn next_collapse(parts: &[MustRead], demoted: &[bool], collapsed: &[bool]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, part) in parts.iter().enumerate() {
        if !demoted[index] || collapsed[index] {
            continue;
        }
        best = Some(match best {
            None => index,
            Some(current) => {
                let (rank_best, rank_new) = (
                    must_read_rank(parts[current].kind),
                    must_read_rank(part.kind),
                );
                if rank_new < rank_best
                    || (rank_new == rank_best
                        && part.kind == MustReadKind::SpecFile
                        && index > current)
                {
                    index
                } else {
                    current
                }
            }
        });
    }
    best
}

fn cut_at_ceiling(whole: &str, ceiling: usize) -> String {
    let total = whole.len();
    let marker = format!("\n{CEILING_MARKER_PREFIX}{total} bytes)");
    if marker.len() >= ceiling {
        return prefix(&marker[1..], ceiling).into();
    }
    let mut keep = ceiling - marker.len();
    while !whole.is_char_boundary(keep) {
        keep -= 1;
    }
    format!("{}{}", &whole[..keep], marker)
}

fn shown_chars_for(part: &MustRead, cap_chars: usize, demoted: bool) -> usize {
    let total = scalar_count(&part.body);
    let limit = if demoted {
        DEMOTED_HEAD_CHARS
    } else {
        cap_chars
    };
    limit.min(total)
}

fn render_part(part: &MustRead, cap_chars: usize, demoted: bool) -> String {
    let total = scalar_count(&part.body);
    let limit = if demoted {
        DEMOTED_HEAD_CHARS
    } else {
        cap_chars
    };
    let shown = head_chars(&part.body, limit.min(total));
    let shown_count = scalar_count(shown);
    let mut out = format!("{}: {}", part.label, shown.replace('\n', "\n  "));
    out.push('\n');
    out.push_str(&truncation_line(shown_count, total, part.rest.as_deref()));
    out
}

fn render_index_item(item: &IndexItem) -> String {
    let size = match item.bytes {
        Some(bytes) => format!("{bytes} bytes"),
        None => "size unknown".into(),
    };
    format!("{} - {}, {}", item.path, item.kind_label, size)
}

/// Index line naming where the rest of a shortened or collapsed must-read body
/// lives. Omitted when the body was rendered whole or when `index_paths`
/// already carries an entry for the same path.
pub(crate) fn shortened_index_line(
    part: &MustRead,
    shown_chars: usize,
    index_paths: &BTreeSet<&str>,
) -> Option<String> {
    let total = scalar_count(&part.body);
    if shown_chars >= total {
        return None;
    }
    let rest = part.rest.as_deref()?;
    if index_paths.contains(rest) {
        return None;
    }
    Some(format!(
        "{rest} - rest of {} ({shown_chars}/{total} chars inline, {} bytes total)",
        part.label,
        part.body.len()
    ))
}

fn next_demotion(parts: &[MustRead], demoted: &[bool]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, part) in parts.iter().enumerate() {
        if demoted[index] {
            continue;
        }
        best = Some(match best {
            None => index,
            Some(current) => {
                let (rank_best, rank_new) = (
                    must_read_rank(parts[current].kind),
                    must_read_rank(part.kind),
                );
                if rank_new < rank_best
                    || (rank_new == rank_best
                        && part.kind == MustReadKind::SpecFile
                        && index > current)
                {
                    index
                } else {
                    current
                }
            }
        });
    }
    best
}

fn with_dead(head: &str, dead: Option<&str>, rest: &str) -> String {
    let Some(dead) = dead else {
        return rest.into();
    };
    let mut out = String::with_capacity(head.len() + dead.len() + rest.len() + 2);
    out.push_str(head);
    out.push('\n');
    out.push_str(dead);
    out.push_str(rest.strip_prefix(head).unwrap_or(""));
    out
}

fn render_field_line(key: &str, value: &str) -> String {
    format!("{}: {}", key, value.replace('\n', "\n  "))
}

struct PackLayout<'a> {
    head: &'a str,
    cap_chars: usize,
    field_lines: &'a [String],
    index_all: &'a [String],
    demoted: &'a [bool],
    collapsed: &'a [bool],
    kept_index: usize,
    include_shortened_index: bool,
}

fn assemble(input: &PackInput, layout: &PackLayout<'_>) -> String {
    let mut sections = vec![layout.head.to_string()];
    // Fields ALWAYS come before must-read bodies so the agent never loses
    // task, acceptance, worktree, branch, checks, rights, report, diff_range,
    // or copy metadata to a long body.
    if !layout.field_lines.is_empty() {
        sections.extend(layout.field_lines.iter().cloned());
    }
    for (index, part) in input.must_read.iter().enumerate() {
        if layout.collapsed[index] {
            sections.push(render_collapsed(part));
        } else {
            sections.push(render_part(part, layout.cap_chars, layout.demoted[index]));
        }
    }
    let mut index_lines: Vec<String> = layout.index_all[..layout.kept_index].to_vec();
    if layout.kept_index < layout.index_all.len() {
        index_lines.push(format!(
            "... {} index items omitted (pack ceiling)",
            layout.index_all.len() - layout.kept_index
        ));
    }
    if layout.include_shortened_index {
        let index_paths: BTreeSet<&str> =
            input.index.iter().map(|item| item.path.as_str()).collect();
        for (index, part) in input.must_read.iter().enumerate() {
            let shown = if layout.collapsed[index] {
                0
            } else {
                shown_chars_for(part, layout.cap_chars, layout.demoted[index])
            };
            if let Some(line) = shortened_index_line(part, shown, &index_paths) {
                index_lines.push(line);
            }
        }
    }
    if !index_lines.is_empty() {
        sections.extend(index_lines);
    }
    sections.join("\n")
}

fn render_head(input: &PackInput) -> String {
    let mut head = format!(
        "Context pack (role: {})\n{}",
        input.role,
        data_rule::CONTENT_IS_DATA_RULE
    );
    if let Err(kind) = validate_tiers(input, &input.required) {
        head.push_str(&format!(
            "\npack error: must-read {} missing inline",
            kind.as_str()
        ));
    }
    head
}

/// A rendered pack, and what the rendering left out of it.
pub struct RenderedPack {
    pub text: String,
    /// Bytes of seat context before the turn-specific fields.
    pub prefix_bytes: usize,
    /// The text ends at the hard ceiling: something of the pack is not in it.
    pub cut_at_ceiling: bool,
    /// Some index paths are only recoverable from the full pack.
    pub index_omitted: bool,
    /// A must-read body is shown in part, and no path says where the rest is.
    pub rest_not_stored: bool,
}

/// Render an L2 context pack governed solely by `input.pack_ceiling_bytes`
/// and `input.inline_cap_chars`.
///
/// Order: header, dead ends (exempt from the ceiling), all field lines
/// verbatim, must-read bodies (demoted/collapsed by importance: diff, spec
/// files, previous verdict, task), and index lines (including pointers to
/// the rest of any shortened or collapsed must-read body).
pub fn render_pack(input: &PackInput) -> String {
    render(input).text
}

/// [`render_pack`], with what it left out.
pub fn render(input: &PackInput) -> RenderedPack {
    render_pack_with_prefix(input, 0)
}

/// Render seat fields before turn fields and dead ends.
pub fn render_pack_with_prefix(input: &PackInput, seat_fields: usize) -> RenderedPack {
    let head = render_head(input);
    let field_lines: Vec<String> = input
        .fields
        .iter()
        .map(|(key, value)| render_field_line(key, value))
        .collect();
    let index_all: Vec<String> = input.index.iter().map(render_index_item).collect();
    let prefix_bytes = head.len()
        + field_lines[..seat_fields]
            .iter()
            .map(|line| line.len() + 1)
            .sum::<usize>();
    let mut demoted = vec![false; input.must_read.len()];
    let mut collapsed = vec![false; input.must_read.len()];
    let mut kept_index = index_all.len();
    let mut include_shortened_index = true;

    loop {
        let whole = assemble(
            input,
            &PackLayout {
                head: &head,
                cap_chars: input.inline_cap_chars,
                field_lines: &field_lines,
                index_all: &index_all,
                demoted: &demoted,
                collapsed: &collapsed,
                kept_index,
                include_shortened_index,
            },
        );
        let done = |text: &str, cut_at_ceiling| {
            let end = text.floor_char_boundary(prefix_bytes.min(text.len()));
            let anchor = if seat_fields == 0 {
                &head
            } else {
                &text[..end]
            };
            RenderedPack {
                text: with_dead(anchor, input.dead_ends.as_deref(), text),
                prefix_bytes: end,
                cut_at_ceiling,
                index_omitted: kept_index < index_all.len(),
                rest_not_stored: input.must_read.iter().enumerate().any(|(at, part)| {
                    part.rest.is_none()
                        && !part.body.is_empty()
                        && (collapsed[at]
                            || shown_chars_for(part, input.inline_cap_chars, demoted[at])
                                < scalar_count(&part.body))
                }),
            }
        };
        if whole.len() <= input.pack_ceiling_bytes {
            return done(&whole, false);
        }
        if let Some(next) = next_demotion(&input.must_read, &demoted) {
            demoted[next] = true;
            continue;
        }
        if kept_index > 0 {
            kept_index -= 1;
            continue;
        }
        if let Some(next) = next_collapse(&input.must_read, &demoted, &collapsed) {
            collapsed[next] = true;
            continue;
        }
        if include_shortened_index {
            include_shortened_index = false;
            continue;
        }
        let cut = cut_at_ceiling(&whole, input.pack_ceiling_bytes);
        return done(&cut, true);
    }
}

/// Render the full pack without applying `pack_ceiling_bytes` demotion,
/// index trimming, collapse, or hard cut. Used when `render_pack` hits the
/// ceiling marker so the caller can save the complete pack to a seat-readable
/// file.
pub fn render_pack_uncapped(input: &PackInput) -> String {
    let head = render_head(input);
    let field_lines: Vec<String> = input
        .fields
        .iter()
        .map(|(key, value)| render_field_line(key, value))
        .collect();
    let index_all: Vec<String> = input.index.iter().map(render_index_item).collect();
    let demoted = vec![false; input.must_read.len()];
    let collapsed = vec![false; input.must_read.len()];
    let whole = assemble(
        input,
        &PackLayout {
            head: &head,
            cap_chars: usize::MAX,
            field_lines: &field_lines,
            index_all: &index_all,
            demoted: &demoted,
            collapsed: &collapsed,
            kept_index: index_all.len(),
            include_shortened_index: true,
        },
    );
    with_dead(&head, input.dead_ends.as_deref(), &whole)
}

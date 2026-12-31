//! Per-layer byte counts for a rendered role pack.
//!
//! Layer 1 is the index lines the agent always sees (including pointers to
//! the rest of shortened or collapsed must-read bodies). Layer 2 is what the
//! pack inlines: must-read bodies actually rendered (full or demoted head),
//! field lines and dead ends. Layer 3 is reference material only listed by
//! path: its full size is available on request, and nothing of its body is
//! inlined unless a part is rendered in layer 2. `framing_bytes` is the
//! residue of the rendered pack (head line, separators, pack-error or
//! content-is-data sentence, collapsed/omitted/truncation markers) and is
//! never attributed to a layer.
//!
//! Counts are taken from substrings of the rendered pack itself, reusing
//! the same render helpers as `render_pack`, so a part only counts when its
//! exact rendered form is present in what was sent.

use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PackLayerBytes {
    pub layer1_bytes: u64,
    pub layer2_bytes: u64,
    pub layer3_inlined_bytes: u64,
    pub layer3_available_bytes: u64,
    pub framing_bytes: u64,
}

fn present(rendered: &str, candidate: &str) -> bool {
    !candidate.is_empty() && rendered.contains(candidate)
}

/// Shown-body length, in original body bytes, for a rendered part candidate.
fn shown_body_bytes(part: &super::MustRead, limit_chars: usize) -> u64 {
    let total = part.body.chars().count();
    super::head_chars(&part.body, limit_chars.min(total)).len() as u64
}

pub fn compute_pack_layers(input: &super::PackInput, rendered_pack: &str) -> PackLayerBytes {
    let mut layers = PackLayerBytes::default();
    let index_paths: BTreeSet<&str> = input.index.iter().map(|item| item.path.as_str()).collect();

    for item in &input.index {
        let line = super::render_index_item(item);
        if present(rendered_pack, &line) {
            layers.layer1_bytes = layers.layer1_bytes.saturating_add(line.len() as u64);
        }
        layers.layer3_available_bytes = layers
            .layer3_available_bytes
            .saturating_add(item.bytes.unwrap_or(0));
    }

    for part in &input.must_read {
        let full = super::render_part(part, input.inline_cap_chars, false);
        let demoted = super::render_part(part, input.inline_cap_chars, true);
        let body_len = part.body.len() as u64;
        let shown_chars = if present(rendered_pack, &full) {
            layers.layer2_bytes = layers.layer2_bytes.saturating_add(full.len() as u64);
            layers.layer3_available_bytes = layers.layer3_available_bytes.saturating_add(
                body_len.saturating_sub(shown_body_bytes(part, input.inline_cap_chars)),
            );
            super::shown_chars_for(part, input.inline_cap_chars, false)
        } else if present(rendered_pack, &demoted) {
            layers.layer2_bytes = layers.layer2_bytes.saturating_add(demoted.len() as u64);
            layers.layer3_available_bytes = layers.layer3_available_bytes.saturating_add(
                body_len.saturating_sub(shown_body_bytes(part, super::DEMOTED_HEAD_CHARS)),
            );
            super::shown_chars_for(part, input.inline_cap_chars, true)
        } else {
            // Collapsed to a path listing, or cut at the ceiling: no body
            // bytes are verifiably inlined, so the whole body is available
            // at its rest path and nothing counts in layer 2.
            layers.layer3_available_bytes = layers.layer3_available_bytes.saturating_add(body_len);
            0
        };
        if let Some(line) = super::shortened_index_line(part, shown_chars, &index_paths)
            && present(rendered_pack, &line)
        {
            layers.layer1_bytes = layers.layer1_bytes.saturating_add(line.len() as u64);
        }
    }

    for (key, value) in &input.fields {
        let line = super::render_field_line(key, value);
        if present(rendered_pack, &line) {
            layers.layer2_bytes = layers.layer2_bytes.saturating_add(line.len() as u64);
        }
    }

    if let Some(dead_ends) = input.dead_ends.as_deref()
        && present(rendered_pack, dead_ends)
    {
        layers.layer2_bytes = layers.layer2_bytes.saturating_add(dead_ends.len() as u64);
    }

    // Index items carry no body in PackInput, so a listed reference file
    // contributes no inlined bytes by construction. A must-read part whose
    // body is rendered above is layer 2, including a demoted head.
    layers.layer3_inlined_bytes = 0;
    layers.framing_bytes = (rendered_pack.len() as u64)
        .saturating_sub(layers.layer1_bytes)
        .saturating_sub(layers.layer2_bytes)
        .saturating_sub(layers.layer3_inlined_bytes);
    layers
}

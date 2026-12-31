use super::classes::is_joiner;
use super::emit;

pub(crate) fn emit_chunk(tokens: &mut Vec<String>, chunk: &str) {
    let trimmed = chunk.trim_matches(is_joiner);
    let pieces: Vec<&str> = trimmed.split(is_joiner).filter(|s| !s.is_empty()).collect();
    if pieces.len() >= 2 {
        emit(tokens, trimmed);
    }
    for piece in pieces {
        let parts = camel_parts(piece);
        if parts.len() >= 2 {
            emit(tokens, piece);
        }
        for part in parts {
            emit(tokens, &part);
        }
    }
}

fn camel_parts(piece: &str) -> Vec<String> {
    let mut chars = piece.chars().peekable();
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut previous: Option<char> = None;
    while let Some(current) = chars.next() {
        if previous.is_some_and(|prev| {
            let lower_or_digit =
                prev.is_lowercase() || (prev.is_numeric() && !prev.is_alphabetic());
            let acronym_end =
                prev.is_uppercase() && chars.peek().is_some_and(|next| next.is_lowercase());
            current.is_uppercase() && (lower_or_digit || acronym_end)
        }) {
            parts.push(std::mem::take(&mut part));
        }
        part.push(current);
        previous = Some(current);
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

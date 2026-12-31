pub mod classes;
pub mod words;

use unicode_normalization::UnicodeNormalization;

use crate::TOKEN_CAP_CHARS;
use classes::{is_cjk, is_joiner, is_word};

fn emit(tokens: &mut Vec<String>, token: &str) {
    let folded: String = token
        .chars()
        .flat_map(char::to_lowercase)
        .take(TOKEN_CAP_CHARS)
        .collect();
    if !folded.is_empty() {
        tokens.push(folded);
    }
}

pub fn tokenise(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for line in text.split('\n') {
        let normalized: String = line.nfkc().collect();
        let mut chars = normalized.chars().peekable();
        while let Some(c) = chars.next() {
            if is_cjk(c) {
                let mut previous = c;
                let mut has_pair = false;
                while chars.peek().is_some_and(|next| is_cjk(*next)) {
                    if let Some(next) = chars.next() {
                        let pair: String = [previous, next].into_iter().collect();
                        emit(&mut tokens, &pair);
                        previous = next;
                        has_pair = true;
                    }
                }
                if !has_pair {
                    emit(&mut tokens, &c.to_string());
                }
            } else if is_word(c) || is_joiner(c) {
                let mut chunk = String::from(c);
                while chars
                    .peek()
                    .is_some_and(|next| is_word(*next) || is_joiner(*next))
                {
                    if let Some(next) = chars.next() {
                        chunk.push(next);
                    }
                }
                words::emit_chunk(&mut tokens, &chunk);
            }
        }
    }
    tokens
}

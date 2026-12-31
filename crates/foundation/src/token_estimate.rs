//! One estimate of the tokens a text costs, for every place that shows or
//! limits them: four ASCII bytes make a token, any other character is one.

/// What of a text the estimate counts, so that parts can be added up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenCount {
    ascii: usize,
    other: usize,
}

impl TokenCount {
    pub fn of(text: &str) -> Self {
        let ascii = text.bytes().filter(u8::is_ascii).count();
        let other = text.chars().filter(|c| !c.is_ascii()).count();
        Self { ascii, other }
    }

    pub fn push(&mut self, c: char) {
        if c.is_ascii() {
            self.ascii += 1;
        } else {
            self.other += 1;
        }
    }

    pub fn plus(self, more: Self) -> Self {
        Self {
            ascii: self.ascii + more.ascii,
            other: self.other + more.other,
        }
    }

    pub fn less(self, part: Self) -> Self {
        Self {
            ascii: self.ascii.saturating_sub(part.ascii),
            other: self.other.saturating_sub(part.other),
        }
    }

    pub fn tokens(self) -> usize {
        self.ascii.div_ceil(4) + self.other
    }
}

/// The estimated tokens of a whole text.
pub fn est_tokens(text: &str) -> usize {
    TokenCount::of(text).tokens()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chinese_character_is_one_token_and_four_ascii_bytes_are_one() {
        for (text, tokens) in [("", 0), ("a", 1), ("abcd", 1), ("abcde", 2), ("中文", 2)] {
            assert_eq!(est_tokens(text), tokens, "{text}");
        }
        let (whole, part) = (TokenCount::of("中文 abc"), TokenCount::of("中a"));
        assert_eq!(whole.less(part).plus(part), whole);
        let mut pushed = TokenCount::default();
        "中文 abc".chars().for_each(|c| pushed.push(c));
        assert_eq!(pushed, whole);
    }
}

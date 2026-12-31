use std::collections::BTreeMap;

use wefton_foundation::core_error::{JsonNumber, JsonValue};

const MAX_DEPTH: usize = 16;

fn encode_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub(crate) fn encode(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Number(JsonNumber::Signed(n)) => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Unsigned(n)) => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Float(n)) if n.is_finite() => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Float(_)) => out.push_str("null"),
        JsonValue::String(text) => encode_string(text, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                encode(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                encode_string(key, out);
                out.push(':');
                encode(item, out);
            }
            out.push('}');
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn skip_space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        self.skip_space();
        (self.bytes.get(self.at) == Some(&byte)).then(|| self.at += 1)
    }

    fn literal(&mut self, word: &str, value: JsonValue) -> Option<JsonValue> {
        self.text.get(self.at..)?.starts_with(word).then(|| {
            self.at += word.len();
            value
        })
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.at..self.at + 4)?;
        self.at += 4;
        u32::from_str_radix(digits, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            let ch = self.text.get(self.at..)?.chars().next()?;
            self.at += ch.len_utf8();
            match ch {
                '"' => return Some(out),
                '\\' => {
                    let escaped = *self.bytes.get(self.at)?;
                    self.at += 1;
                    match escaped {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&first) {
                                if self.text.get(self.at..self.at + 2)? != "\\u" {
                                    return None;
                                }
                                self.at += 2;
                                let second = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return None;
                                }
                                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                            } else {
                                first
                            };
                            out.push(char::from_u32(code)?);
                        }
                        _ => return None,
                    }
                }
                c if (c as u32) < 0x20 => return None,
                c => out.push(c),
            }
        }
    }

    fn number(&mut self) -> Option<JsonValue> {
        let start = self.at;
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        while self.bytes.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        let digits = self.text.get(start..self.at)?;
        if digits.starts_with('-') {
            digits.parse::<i64>().ok().map(JsonNumber::from_i64)
        } else {
            digits.parse::<u64>().ok().map(JsonNumber::Unsigned)
        }
        .map(JsonValue::Number)
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_space();
        match *self.bytes.get(self.at)? {
            b'n' => self.literal("null", JsonValue::Null),
            b't' => self.literal("true", JsonValue::Bool(true)),
            b'f' => self.literal("false", JsonValue::Bool(false)),
            b'"' => self.string().map(JsonValue::String),
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(b']').is_some() {
                    return Some(JsonValue::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.eat(b']').is_some() {
                        return Some(JsonValue::Array(items));
                    }
                    self.eat(b',')?;
                }
            }
            b'{' => {
                self.at += 1;
                let mut map = BTreeMap::new();
                if self.eat(b'}').is_some() {
                    return Some(JsonValue::Object(map));
                }
                loop {
                    let key = self.string()?;
                    self.eat(b':')?;
                    let item = self.value(depth + 1)?;
                    if map.insert(key, item).is_some() {
                        return None;
                    }
                    if self.eat(b'}').is_some() {
                        return Some(JsonValue::Object(map));
                    }
                    self.eat(b',')?;
                }
            }
            _ => self.number(),
        }
    }
}

pub(crate) fn parse(text: &str) -> Option<JsonValue> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        text,
        at: 0,
    };
    let value = reader.value(0)?;
    reader.skip_space();
    (reader.at == text.len()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_escapes_and_numbers() {
        let value = JsonValue::Object(BTreeMap::from([
            (
                "path".to_string(),
                JsonValue::String("a \"q\"\\b\n\u{1}é😀".to_string()),
            ),
            (
                "size".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            ),
            ("neg".to_string(), JsonValue::Number(JsonNumber::Signed(-3))),
            (
                "list".to_string(),
                JsonValue::Array(vec![JsonValue::Null, JsonValue::Bool(true)]),
            ),
        ]));
        let mut text = String::new();
        encode(&value, &mut text);
        assert_eq!(parse(&text), Some(value));
        assert_eq!(
            parse("\"\\ud83d\\ude00\""),
            Some(JsonValue::String("😀".into()))
        );
    }

    #[test]
    fn malformed_text_is_refused() {
        for text in [
            "",
            "{",
            "{\"a\":1,}",
            "[1 2]",
            "{\"a\":1,\"a\":2}",
            "1.5",
            "1 x",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}

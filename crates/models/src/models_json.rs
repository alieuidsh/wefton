use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub(crate) fn str_of(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

pub(crate) struct JsonReader<'a> {
    text: &'a str,
    index: usize,
    depth: usize,
}

pub(crate) fn parse_json(text: &str) -> Option<JsonValue> {
    let mut reader = JsonReader {
        text,
        index: 0,
        depth: 0,
    };
    let value = reader.value()?;
    reader.skip_space();
    (reader.index == text.len()).then_some(value)
}

impl JsonReader<'_> {
    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.index += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.index).copied()
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.index += 1)
    }

    fn word(&mut self, word: &str, value: JsonValue) -> Option<JsonValue> {
        self.text[self.index..].starts_with(word).then(|| {
            self.index += word.len();
            value
        })
    }

    fn value(&mut self) -> Option<JsonValue> {
        self.skip_space();
        match self.peek()? {
            b'{' => self.nested(Self::object),
            b'[' => self.nested(Self::array),
            b'"' => self.string().map(JsonValue::String),
            b't' => self.word("true", JsonValue::Bool(true)),
            b'f' => self.word("false", JsonValue::Bool(false)),
            b'n' => self.word("null", JsonValue::Null),
            _ => self.number(),
        }
    }

    fn nested(&mut self, parse: fn(&mut Self) -> Option<JsonValue>) -> Option<JsonValue> {
        self.depth += 1;
        let value = if self.depth > 64 { None } else { parse(self) };
        self.depth -= 1;
        value
    }

    fn object(&mut self) -> Option<JsonValue> {
        self.index += 1;
        let mut map = BTreeMap::new();
        self.skip_space();
        if self.eat(b'}').is_some() {
            return Some(JsonValue::Object(map));
        }
        loop {
            self.skip_space();
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.string()?;
            self.skip_space();
            self.eat(b':')?;
            map.insert(key, self.value()?);
            self.skip_space();
            if self.eat(b'}').is_some() {
                return Some(JsonValue::Object(map));
            }
            self.eat(b',')?;
        }
    }

    fn array(&mut self) -> Option<JsonValue> {
        self.index += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.eat(b']').is_some() {
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_space();
            if self.eat(b']').is_some() {
                return Some(JsonValue::Array(items));
            }
            self.eat(b',')?;
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.index..self.index + 4)?;
        self.index += 4;
        u32::from_str_radix(digits, 16).ok()
    }

    fn unicode(&mut self) -> Option<char> {
        let mut code = self.hex4()?;
        if (0xD800..0xDC00).contains(&code) && self.text[self.index..].starts_with("\\u") {
            self.index += 2;
            let low = self.hex4()?;
            code = 0x10000 + ((code - 0xD800) << 10) + low.checked_sub(0xDC00)?;
        }
        char::from_u32(code)
    }

    fn escape(&mut self) -> Option<char> {
        let escape = self.text[self.index..].chars().next()?;
        self.index += escape.len_utf8();
        Some(match escape {
            '"' | '\\' | '/' => escape,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => self.unicode()?,
            _ => return None,
        })
    }

    fn string(&mut self) -> Option<String> {
        self.index += 1;
        let mut out = String::new();
        loop {
            let c = self.text[self.index..].chars().next()?;
            self.index += c.len_utf8();
            match c {
                '"' => return Some(out),
                '\\' => out.push(self.escape()?),
                c if (c as u32) < 0x20 => return None,
                c => out.push(c),
            }
        }
    }

    fn digits(&mut self) -> bool {
        let from = self.index;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.index += 1;
        }
        self.index > from
    }

    fn number(&mut self) -> Option<JsonValue> {
        let start = self.index;
        if self.peek() == Some(b'-') {
            self.index += 1;
        }
        if self.peek() == Some(b'0') {
            self.index += 1;
        } else if !self.digits() {
            return None;
        }
        let mut float = false;
        if self.peek() == Some(b'.') {
            float = true;
            self.index += 1;
            if !self.digits() {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            float = true;
            self.index += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.index += 1;
            }
            if !self.digits() {
                return None;
            }
        }
        let text = &self.text[start..self.index];
        let _ = float;
        let number = JsonNumber::parse_json_token(text)?;
        Some(JsonValue::Number(number))
    }
}

pub(crate) fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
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
    out
}

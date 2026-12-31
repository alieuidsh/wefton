use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub(super) struct JsonParser<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) offset: usize,
}

impl JsonParser<'_> {
    pub(super) fn whitespace(&mut self) {
        while self.offset < self.bytes.len() && self.bytes[self.offset].is_ascii_whitespace() {
            self.offset += 1;
        }
    }

    fn string(&mut self) -> Result<String, ()> {
        if self.bytes.get(self.offset) != Some(&b'"') {
            return Err(());
        }
        self.offset += 1;
        let mut out = String::new();
        while let Some(&byte) = self.bytes.get(self.offset) {
            self.offset += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = *self.bytes.get(self.offset).ok_or(())?;
                    self.offset += 1;
                    match escaped {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.hex_quad()?;
                            let scalar = if (0xd800..=0xdbff).contains(&code) {
                                if self.bytes.get(self.offset..self.offset + 2) != Some(b"\\u") {
                                    return Err(());
                                }
                                self.offset += 2;
                                let low = self.hex_quad()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err(());
                                }
                                0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00)
                            } else if (0xdc00..=0xdfff).contains(&code) {
                                return Err(());
                            } else {
                                code
                            };
                            out.push(char::from_u32(scalar).ok_or(())?);
                        }
                        _ => return Err(()),
                    }
                }
                0..=0x1f => return Err(()),
                0x20..=0x7f => out.push(char::from(byte)),
                _ => {
                    self.offset -= 1;
                    let width = match byte {
                        0xc2..=0xdf => 2,
                        0xe0..=0xef => 3,
                        0xf0..=0xf4 => 4,
                        _ => return Err(()),
                    };
                    let bytes = self.bytes.get(self.offset..self.offset + width).ok_or(())?;
                    let ch = std::str::from_utf8(bytes)
                        .map_err(|_| ())?
                        .chars()
                        .next()
                        .ok_or(())?;
                    out.push(ch);
                    self.offset += ch.len_utf8();
                }
            }
        }
        Err(())
    }

    fn hex_quad(&mut self) -> Result<u32, ()> {
        let digits = self.bytes.get(self.offset..self.offset + 4).ok_or(())?;
        let mut value = 0u32;
        for digit in digits {
            value = value * 16
                + match digit {
                    b'0'..=b'9' => u32::from(*digit - b'0'),
                    b'a'..=b'f' => u32::from(*digit - b'a' + 10),
                    b'A'..=b'F' => u32::from(*digit - b'A' + 10),
                    _ => return Err(()),
                };
        }
        self.offset += 4;
        Ok(value)
    }

    pub(super) fn value(&mut self, depth: usize) -> Result<JsonValue, ()> {
        if depth > 64 {
            return Err(());
        }
        self.whitespace();
        match self.bytes.get(self.offset).copied().ok_or(())? {
            b'n' if self.bytes.get(self.offset..self.offset + 4) == Some(b"null") => {
                self.offset += 4;
                Ok(JsonValue::Null)
            }
            b't' if self.bytes.get(self.offset..self.offset + 4) == Some(b"true") => {
                self.offset += 4;
                Ok(JsonValue::Bool(true))
            }
            b'f' if self.bytes.get(self.offset..self.offset + 5) == Some(b"false") => {
                self.offset += 5;
                Ok(JsonValue::Bool(false))
            }
            b'"' => self.string().map(JsonValue::String),
            b'[' => {
                self.offset += 1;
                let mut items = Vec::new();
                self.whitespace();
                if self.bytes.get(self.offset) == Some(&b']') {
                    self.offset += 1;
                    return Ok(JsonValue::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.whitespace();
                    match self.bytes.get(self.offset) {
                        Some(b',') => self.offset += 1,
                        Some(b']') => {
                            self.offset += 1;
                            break;
                        }
                        _ => return Err(()),
                    }
                }
                Ok(JsonValue::Array(items))
            }
            b'{' => {
                self.offset += 1;
                let mut fields = BTreeMap::new();
                self.whitespace();
                if self.bytes.get(self.offset) == Some(&b'}') {
                    self.offset += 1;
                    return Ok(JsonValue::Object(fields));
                }
                loop {
                    self.whitespace();
                    let key = self.string()?;
                    self.whitespace();
                    if self.bytes.get(self.offset) != Some(&b':') {
                        return Err(());
                    }
                    self.offset += 1;
                    if fields.insert(key, self.value(depth + 1)?).is_some() {
                        return Err(());
                    }
                    self.whitespace();
                    match self.bytes.get(self.offset) {
                        Some(b',') => self.offset += 1,
                        Some(b'}') => {
                            self.offset += 1;
                            break;
                        }
                        _ => return Err(()),
                    }
                }
                Ok(JsonValue::Object(fields))
            }
            b'-' | b'0'..=b'9' => {
                let start = self.offset;
                if self.bytes.get(self.offset) == Some(&b'-') {
                    self.offset += 1;
                }
                match self.bytes.get(self.offset) {
                    Some(b'0') => self.offset += 1,
                    Some(b'1'..=b'9') => {
                        self.offset += 1;
                        while matches!(self.bytes.get(self.offset), Some(b'0'..=b'9')) {
                            self.offset += 1;
                        }
                    }
                    _ => return Err(()),
                }
                let mut floating = false;
                if self.bytes.get(self.offset) == Some(&b'.') {
                    floating = true;
                    self.offset += 1;
                    let digits = self.offset;
                    while matches!(self.bytes.get(self.offset), Some(b'0'..=b'9')) {
                        self.offset += 1;
                    }
                    if digits == self.offset {
                        return Err(());
                    }
                }
                if matches!(self.bytes.get(self.offset), Some(b'e' | b'E')) {
                    floating = true;
                    self.offset += 1;
                    if matches!(self.bytes.get(self.offset), Some(b'+' | b'-')) {
                        self.offset += 1;
                    }
                    let digits = self.offset;
                    while matches!(self.bytes.get(self.offset), Some(b'0'..=b'9')) {
                        self.offset += 1;
                    }
                    if digits == self.offset {
                        return Err(());
                    }
                }
                let text = std::str::from_utf8(&self.bytes[start..self.offset]).map_err(|_| ())?;
                let _ = floating;
                let number = JsonNumber::parse_json_token(text).ok_or(())?;
                Ok(JsonValue::Number(number))
            }
            _ => Err(()),
        }
    }
}

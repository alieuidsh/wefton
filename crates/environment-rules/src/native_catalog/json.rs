use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

fn bad_json() -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("records_bad_json".to_string()),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Embedded asset is not valid JSON.".to_string(),
        details,
    }
}

fn too_large() -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("records_too_large".to_string()),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Embedded asset exceeds 262144 bytes.".to_string(),
        details,
    }
}

pub(super) fn decode(text: &str) -> Result<JsonValue, WeftonError> {
    if text.len() > 262_144 {
        return Err(too_large());
    }
    let mut decoder = Decoder::new(text);
    let value = decoder.value(0)?;
    decoder.whitespace();
    if decoder.peek().is_some() {
        return Err(bad_json());
    }
    Ok(value)
}

pub(super) struct Decoder<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Decoder<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }

    fn literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, WeftonError> {
        if !self.text[self.pos..].starts_with(literal) {
            return Err(bad_json());
        }
        self.pos += literal.len();
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue, WeftonError> {
        self.whitespace();
        match self.peek() {
            Some(b'{') if depth < 64 => self.object(depth + 1),
            Some(b'[') if depth < 64 => self.array(depth + 1),
            Some(b'"') => self.string().map(JsonValue::String),
            Some(b'-' | b'0'..=b'9') => self.number().map(JsonValue::Number),
            Some(b't') => self.literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.literal("null", JsonValue::Null),
            _ => Err(bad_json()),
        }
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue, WeftonError> {
        self.pos += 1;
        let mut values = Vec::new();
        self.whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(values));
        }
        loop {
            values.push(self.value(depth)?);
            self.whitespace();
            match self.peek() {
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(values));
                }
                Some(b',') => self.pos += 1,
                _ => return Err(bad_json()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue, WeftonError> {
        self.pos += 1;
        let mut values = BTreeMap::new();
        self.whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(values));
        }
        loop {
            self.whitespace();
            let key = self.string()?;
            self.whitespace();
            if self.peek() != Some(b':') {
                return Err(bad_json());
            }
            self.pos += 1;
            let value = self.value(depth)?;
            values.insert(key, value);
            self.whitespace();
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(values));
                }
                Some(b',') => self.pos += 1,
                _ => return Err(bad_json()),
            }
        }
    }

    fn hex_quad(&mut self) -> Result<u16, WeftonError> {
        let mut value = 0u16;
        for _ in 0..4 {
            let digit = match self.peek() {
                Some(byte @ b'0'..=b'9') => byte - b'0',
                Some(byte @ b'a'..=b'f') => byte - b'a' + 10,
                Some(byte @ b'A'..=b'F') => byte - b'A' + 10,
                _ => return Err(bad_json()),
            };
            self.pos += 1;
            value = value * 16 + u16::from(digit);
        }
        Ok(value)
    }

    fn unicode_escape(&mut self) -> Result<char, WeftonError> {
        let first = self.hex_quad()?;
        let scalar = if (0xd800..=0xdbff).contains(&first) {
            if self.text.as_bytes().get(self.pos..self.pos + 2) != Some(b"\\u") {
                return Err(bad_json());
            }
            self.pos += 2;
            let second = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return Err(bad_json());
            }
            0x10000 + ((u32::from(first) - 0xd800) << 10) + (u32::from(second) - 0xdc00)
        } else {
            u32::from(first)
        };
        char::from_u32(scalar).ok_or_else(bad_json)
    }

    pub(super) fn string(&mut self) -> Result<String, WeftonError> {
        if self.peek() != Some(b'"') {
            return Err(bad_json());
        }
        self.pos += 1;
        let mut output = String::new();
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(output);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let escaped = match self.peek() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            self.pos += 1;
                            output.push(self.unicode_escape()?);
                            continue;
                        }
                        _ => return Err(bad_json()),
                    };
                    self.pos += 1;
                    output.push(escaped);
                }
                Some(0..=31) | None => return Err(bad_json()),
                Some(_) => {
                    let next = self.text[self.pos..].chars().next().ok_or_else(bad_json)?;
                    self.pos += next.len_utf8();
                    output.push(next);
                }
            }
        }
    }

    pub(super) fn number(&mut self) -> Result<JsonNumber, WeftonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(bad_json());
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(bad_json()),
        }
        let mut fractional = false;
        if self.peek() == Some(b'.') {
            fractional = true;
            self.pos += 1;
            let digits = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == digits {
                return Err(bad_json());
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            fractional = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let digits = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == digits {
                return Err(bad_json());
            }
        }
        let token = &self.text[start..self.pos];
        let _ = fractional;
        if token == "-0" {
            return Ok(JsonNumber::Float(-0.0));
        }
        JsonNumber::parse_json_token(token).ok_or_else(bad_json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_json_string_valid_controls() {
        let mut decoder = Decoder::new(r#""a\n\"\\\/\b\f\r\t\u00e9\ud83d\ude00終""#);
        assert_eq!(decoder.string().unwrap(), "a\n\"\\/\u{8}\u{c}\r\té😀終");
    }

    #[test]
    fn native_json_string_invalid_controls() {
        for input in [
            r#""\ud800""#,
            r#""\udc00""#,
            r#""\ud800\u0041""#,
            r#""\x""#,
            "\"a\n\"",
            "\"unterminated",
        ] {
            let error = Decoder::new(input).string().unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "Embedded asset is not valid JSON.");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("records_bad_json".into()))
            );
        }
    }

    #[test]
    fn native_json_number_valid_controls() {
        for (input, expected) in [
            ("0", JsonNumber::Signed(0)),
            ("-42", JsonNumber::Signed(-42)),
            ("18446744073709551615", JsonNumber::Unsigned(u64::MAX)),
            (
                "18446744073709551616",
                JsonNumber::Float(18446744073709551616.0),
            ),
            ("1.25e2", JsonNumber::Float(125.0)),
        ] {
            assert_eq!(Decoder::new(input).number().unwrap(), expected);
        }
        match Decoder::new("-0").number().unwrap() {
            JsonNumber::Float(value) => assert!(value == 0.0 && value.is_sign_negative()),
            _ => panic!("negative zero must remain a float"),
        }
    }

    #[test]
    fn native_json_number_canonical_forms() {
        assert!(matches!(
            Decoder::new("0").number().unwrap(),
            JsonNumber::Unsigned(0)
        ));
        assert!(matches!(
            Decoder::new("42").number().unwrap(),
            JsonNumber::Unsigned(42)
        ));
        assert!(matches!(
            Decoder::new("-42").number().unwrap(),
            JsonNumber::Signed(-42)
        ));
        assert!(matches!(
            Decoder::new("18446744073709551615").number().unwrap(),
            JsonNumber::Unsigned(u64::MAX)
        ));
        assert!(matches!(
            Decoder::new("18446744073709551616").number().unwrap(),
            JsonNumber::Float(_)
        ));
    }

    #[test]
    fn native_json_number_invalid_controls() {
        for input in ["", "-", "01", "1.", "1e", "1e+", "1e9999"] {
            let error = Decoder::new(input).number().unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "Embedded asset is not valid JSON.");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("records_bad_json".into()))
            );
        }
    }

    #[test]
    fn native_json_containers_and_last_member() {
        let value = decode(r#" { "a": [true, null, -2], "\u0061": {"x": false} } "#).unwrap();
        let mut inner = BTreeMap::new();
        inner.insert("x".to_string(), JsonValue::Bool(false));
        let mut expected = BTreeMap::new();
        expected.insert("a".to_string(), JsonValue::Object(inner));
        assert_eq!(value, JsonValue::Object(expected));
        assert_eq!(decode("[ ]").unwrap(), JsonValue::Array(Vec::new()));
    }

    #[test]
    fn native_json_rejects_invalid_complete_input_and_overwritten_values() {
        for input in [
            "",
            "true false",
            "[1,]",
            "{\"a\":1,}",
            "[1 2]",
            "{\"a\" 1}",
            "{\"a\":1e9999,\"a\":0}",
            r#"{"a":"\ud800","a":0}"#,
            "[truex]",
            "/*comment*/null",
        ] {
            let error = decode(input).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "Embedded asset is not valid JSON.");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("records_bad_json".into()))
            );
        }
    }

    #[test]
    fn native_json_depth_and_byte_limits() {
        let at_depth = format!("{}0{}", "[".repeat(64), "]".repeat(64));
        let mut expected = JsonValue::Number(JsonNumber::Signed(0));
        for _ in 0..64 {
            expected = JsonValue::Array(vec![expected]);
        }
        assert_eq!(decode(&at_depth).unwrap(), expected);
        let above_depth = format!("{}0{}", "[".repeat(65), "]".repeat(65));
        assert_eq!(
            decode(&above_depth).unwrap_err().message,
            "Embedded asset is not valid JSON."
        );
        let at_bytes = format!("\"{}\"", "a".repeat(262_142));
        assert_eq!(
            decode(&at_bytes).unwrap(),
            JsonValue::String("a".repeat(262_142))
        );
        let above_bytes = format!("{} ", at_bytes);
        let error = decode(&above_bytes).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, "Embedded asset exceeds 262144 bytes.");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("records_too_large".into()))
        );
        assert_eq!(
            decode(&"x".repeat(262_145)).unwrap_err().message,
            "Embedded asset exceeds 262144 bytes."
        );
    }
}

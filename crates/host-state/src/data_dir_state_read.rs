use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

pub fn read_data_dir_state(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let bytes = boundary.read(relative)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid_state())?;
    parse_json(text)
}

fn invalid_state() -> WeftonError {
    wefton_error(
        ErrorCode::IntegrityFailure,
        "data-dir state file is not valid JSON",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

enum Frame {
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>, Option<String>),
}

pub(crate) fn parse_json(text: &str) -> Result<JsonValue, WeftonError> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let mut open: Vec<Frame> = Vec::new();
    loop {
        reader.skip_ws();
        let mut done = match reader.peek() {
            Some(b'[') => {
                reader.pos += 1;
                reader.skip_ws();
                if reader.eat(b']') {
                    JsonValue::Array(Vec::new())
                } else {
                    open.push(Frame::Array(Vec::new()));
                    continue;
                }
            }
            Some(b'{') => {
                reader.pos += 1;
                reader.skip_ws();
                if reader.eat(b'}') {
                    JsonValue::Object(BTreeMap::new())
                } else {
                    let key = reader.key()?;
                    open.push(Frame::Object(BTreeMap::new(), Some(key)));
                    continue;
                }
            }
            _ => reader.scalar()?,
        };
        loop {
            match open.last_mut() {
                None => {
                    reader.skip_ws();
                    if reader.pos != reader.bytes.len() {
                        return Err(invalid_state());
                    }
                    return Ok(done);
                }
                Some(Frame::Array(items)) => items.push(done),
                Some(Frame::Object(members, key)) => {
                    let name = key.take().ok_or_else(invalid_state)?;
                    members.insert(name, done);
                }
            }
            reader.skip_ws();
            if reader.eat(b',') {
                if let Some(Frame::Object(_, key)) = open.last_mut() {
                    *key = Some(reader.key()?);
                }
                break;
            }
            let (close, closed) = match open.pop() {
                Some(Frame::Array(items)) => (b']', JsonValue::Array(items)),
                Some(Frame::Object(members, _)) => (b'}', JsonValue::Object(members)),
                None => return Err(invalid_state()),
            };
            if !reader.eat(close) {
                return Err(invalid_state());
            }
            done = closed;
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn key(&mut self) -> Result<String, WeftonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            return Err(invalid_state());
        }
        let name = self.string()?;
        self.skip_ws();
        if self.eat(b':') {
            Ok(name)
        } else {
            Err(invalid_state())
        }
    }

    fn scalar(&mut self) -> Result<JsonValue, WeftonError> {
        match self.peek() {
            Some(b'"') => Ok(JsonValue::String(self.string()?)),
            Some(b't') => self.word(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.word(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.word(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(invalid_state()),
        }
    }

    fn word(&mut self, spelling: &[u8], value: JsonValue) -> Result<JsonValue, WeftonError> {
        if self
            .bytes
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(spelling))
        {
            self.pos += spelling.len();
            Ok(value)
        } else {
            Err(invalid_state())
        }
    }

    fn digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
    }

    fn digits_required(&mut self) -> Result<(), WeftonError> {
        let before = self.pos;
        self.digits();
        if self.pos == before {
            Err(invalid_state())
        } else {
            Ok(())
        }
    }

    fn number(&mut self) -> Result<JsonValue, WeftonError> {
        let start = self.pos;
        let negative = self.eat(b'-');
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err(invalid_state()),
        }
        let mut fractional = false;
        if self.eat(b'.') {
            fractional = true;
            self.digits_required()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            fractional = true;
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits_required()?;
        }
        let text =
            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| invalid_state())?;
        let _ = (negative, fractional);
        JsonNumber::parse_json_token(text)
            .map(JsonValue::Number)
            .ok_or_else(invalid_state)
    }

    fn string(&mut self) -> Result<String, WeftonError> {
        if !self.eat(b'"') {
            return Err(invalid_state());
        }
        let mut out: Vec<u8> = Vec::new();
        loop {
            let byte = self.peek().ok_or_else(invalid_state)?;
            self.pos += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    let escaped = self.peek().ok_or_else(invalid_state)?;
                    self.pos += 1;
                    let plain = match escaped {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode_escape()?,
                        _ => return Err(invalid_state()),
                    };
                    let mut utf8 = [0u8; 4];
                    out.extend_from_slice(plain.encode_utf8(&mut utf8).as_bytes());
                }
                0x00..=0x1f => return Err(invalid_state()),
                _ => out.push(byte),
            }
        }
        String::from_utf8(out).map_err(|_| invalid_state())
    }

    fn unicode_escape(&mut self) -> Result<char, WeftonError> {
        let first = self.hex4()?;
        let code = if (0xD800..0xDC00).contains(&first) {
            if !(self.eat(b'\\') && self.eat(b'u')) {
                return Err(invalid_state());
            }
            let second = self.hex4()?;
            if !(0xDC00..0xE000).contains(&second) {
                return Err(invalid_state());
            }
            0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
        } else {
            first
        };
        char::from_u32(code).ok_or_else(invalid_state)
    }

    fn hex4(&mut self) -> Result<u32, WeftonError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = self
                .peek()
                .and_then(|byte| char::from(byte).to_digit(16))
                .ok_or_else(invalid_state)?;
            value = value * 16 + digit;
            self.pos += 1;
        }
        Ok(value)
    }
}

enum Step<'a> {
    Value(&'a JsonValue),
    Key(&'a str),
    Text(&'static str),
}

pub(crate) fn render_json(value: &JsonValue) -> String {
    let mut out = String::new();
    let mut work = vec![Step::Value(value)];
    while let Some(step) = work.pop() {
        match step {
            Step::Text(text) => out.push_str(text),
            Step::Key(key) => push_string(&mut out, key),
            Step::Value(JsonValue::Null) => out.push_str("null"),
            Step::Value(JsonValue::Bool(flag)) => {
                out.push_str(if *flag { "true" } else { "false" });
            }
            Step::Value(JsonValue::Number(number)) => push_number(&mut out, *number),
            Step::Value(JsonValue::String(text)) => push_string(&mut out, text),
            Step::Value(JsonValue::Array(items)) => {
                out.push('[');
                work.push(Step::Text("]"));
                for (index, item) in items.iter().enumerate().rev() {
                    work.push(Step::Value(item));
                    if index > 0 {
                        work.push(Step::Text(","));
                    }
                }
            }
            Step::Value(JsonValue::Object(members)) => {
                out.push('{');
                work.push(Step::Text("}"));
                let entries: Vec<(&String, &JsonValue)> = members.iter().collect();
                for (index, (key, item)) in entries.into_iter().enumerate().rev() {
                    work.push(Step::Value(item));
                    work.push(Step::Text(":"));
                    work.push(Step::Key(key.as_str()));
                    if index > 0 {
                        work.push(Step::Text(","));
                    }
                }
            }
        }
    }
    out
}

fn push_number(out: &mut String, number: JsonNumber) {
    match number {
        JsonNumber::Signed(n) => out.push_str(&n.to_string()),
        JsonNumber::Unsigned(n) => out.push_str(&n.to_string()),
        JsonNumber::Float(f) if f.is_finite() => out.push_str(&format!("{f:?}")),
        JsonNumber::Float(_) => out.push_str("null"),
    }
}

fn push_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

const _: fn(&JsonValue) -> String = render_json;

#[cfg(test)]
mod tests {
    use super::{parse_json, render_json};
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};

    fn number(value: JsonNumber) -> JsonValue {
        JsonValue::Number(value)
    }

    fn parsed_ok(
        result: Result<JsonValue, wefton_foundation::core_error::WeftonError>,
    ) -> JsonValue {
        match result {
            Ok(value) => value,
            Err(_) => panic!("expected Ok, got Err"),
        }
    }

    fn check_parsed_ok(
        result: Result<JsonValue, wefton_foundation::core_error::WeftonError>,
        expected: JsonValue,
    ) {
        let got = parsed_ok(result);
        assert!(got == expected, "parsed value differs");
    }

    #[test]
    fn parses_every_scalar_and_container_kind() {
        let parsed = parse_json(r#" {"a":[1,-2,3.5,true,false,null,"x"],"b":{}} "#);
        let mut expected = BTreeMap::new();
        expected.insert(
            "a".to_string(),
            JsonValue::Array(vec![
                number(JsonNumber::Unsigned(1)),
                number(JsonNumber::Signed(-2)),
                number(JsonNumber::Float(3.5)),
                JsonValue::Bool(true),
                JsonValue::Bool(false),
                JsonValue::Null,
                JsonValue::String("x".to_string()),
            ]),
        );
        expected.insert("b".to_string(), JsonValue::Object(BTreeMap::new()));
        check_parsed_ok(parsed, JsonValue::Object(expected));
    }

    #[test]
    fn refuses_malformed_text_with_integrity_failure() {
        for text in [
            "",
            "   ",
            "[1,]",
            "{\"a\":1,}",
            "[1 2]",
            "{\"a\" 1}",
            "01",
            "1.",
            "-",
            "tru",
            "\"a\u{1}\"",
            "[1] 2",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\u{feff}{}",
        ] {
            match parse_json(text) {
                Err(error) => assert!(
                    error.code == ErrorCode::IntegrityFailure,
                    "malformed input rejected with wrong code"
                ),
                Ok(_) => panic!("malformed input parsed as Ok"),
            }
        }
    }

    #[test]
    fn parses_surrogate_pair_and_escapes() {
        let parsed = parse_json(r#""\ud83d\ude00\n\"\\\/\u00e9""#);
        check_parsed_ok(
            parsed,
            JsonValue::String("\u{1f600}\n\"\\/\u{e9}".to_string()),
        );
    }

    #[test]
    fn integer_overflow_becomes_float_and_duplicates_keep_last() {
        check_parsed_ok(
            parse_json("18446744073709551616"),
            number(JsonNumber::Float(18446744073709551616.0)),
        );
        check_parsed_ok(
            parse_json("-9223372036854775808"),
            number(JsonNumber::Signed(i64::MIN)),
        );
        let mut expected = BTreeMap::new();
        expected.insert("a".to_string(), number(JsonNumber::Unsigned(2)));
        check_parsed_ok(parse_json(r#"{"a":1,"a":2}"#), JsonValue::Object(expected));
    }

    #[test]
    fn deep_nesting_parses_and_renders_without_recursion() {
        let depth = 1000;
        let text = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        let parsed = parse_json(&text);
        assert!(parsed.is_ok());
        if let Ok(value) = parsed {
            assert!(render_json(&value) == text, "render differs");
        }
    }

    #[test]
    fn render_writes_compact_sorted_json_and_escapes_text() {
        let mut members = BTreeMap::new();
        members.insert("z".to_string(), JsonValue::Bool(true));
        members.insert(
            "a\"\u{1}".to_string(),
            JsonValue::String("\t\\".to_string()),
        );
        let value = JsonValue::Object(members);
        assert!(
            render_json(&value) == "{\"a\\\"\\u0001\":\"\\t\\\\\",\"z\":true}",
            "render differs"
        );
    }

    #[test]
    fn render_round_trips_numbers_and_maps_non_finite_to_null() {
        for number_value in [
            JsonNumber::Signed(-7),
            JsonNumber::Unsigned(u64::MAX),
            JsonNumber::Float(1.0e-7),
            JsonNumber::Float(-0.5),
        ] {
            let value = JsonValue::Array(vec![JsonValue::Number(number_value)]);
            check_parsed_ok(parse_json(&render_json(&value)), value);
        }
        assert!(
            render_json(&JsonValue::Number(JsonNumber::Float(f64::NAN))) == "null",
            "non-finite float must render as null"
        );
        assert!(
            render_json(&JsonValue::Number(JsonNumber::Float(f64::INFINITY))) == "null",
            "non-finite float must render as null"
        );
    }
}

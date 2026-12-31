use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

fn fail(code: ErrorCode, message: &str, details: &[(&str, JsonValue)]) -> WeftonError {
    let map = details
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect();
    wefton_error(code, message, &map, &held_value_registry())
}

fn path_text(path: &std::path::Path) -> String {
    path.display().to_string()
}

fn member<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

pub type RuntimeStateFilesConfig = std::collections::BTreeMap<
    String,
    std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
>;

pub fn load_runtime_state_files(
    path: &std::path::Path,
) -> Result<
    crate::st_state_files::RuntimeStateFilesConfig,
    wefton_foundation::core_error::WeftonError,
> {
    let shape = |what: &str| {
        fail(
            ErrorCode::InvalidInput,
            &format!("runtime state file config {}: {what}", path_text(path)),
            &[("path", JsonValue::String(path_text(path)))],
        )
    };
    let JsonValue::Object(top) = read_json_file(path)? else {
        return Err(shape("the top-level value is not an object"));
    };
    let mut config = RuntimeStateFilesConfig::new();
    for (plugin, files) in top {
        let JsonValue::Object(files) = files else {
            return Err(shape(&format!("the value of {plugin} is not an object")));
        };
        config.insert(plugin, files);
    }
    Ok(config)
}

pub fn state_files_of(manifest: &wefton_foundation::core_error::JsonValue) -> Vec<String> {
    let root = match member(manifest, "manifest") {
        Some(JsonValue::Null) | None => manifest,
        Some(inner) => inner,
    };
    let files = member(root, "spec")
        .and_then(|spec| member(spec, "sandbox"))
        .and_then(|sandbox| member(sandbox, "state"))
        .and_then(|state| member(state, "files"));
    match files {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(name) => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRouteContext {
    pub provider: String,
    pub model: String,
    pub context_window: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateFileRefusal {
    StateFileMissing,
}

impl StateFileRefusal {
    fn reason(self) -> &'static str {
        match self {
            StateFileRefusal::StateFileMissing => "state_file_missing",
        }
    }

    fn error(self, plugin_id: &str, name: &str) -> WeftonError {
        let text = |value: &str| JsonValue::String(value.to_string());
        let reason = self.reason();
        fail(
            ErrorCode::Forbidden,
            &format!(
                "runtime {plugin_id} declares the state file {name} but config/runtime-state-files.json has no content for it (reason: {reason})"
            ),
            &[
                ("reason", text(reason)),
                ("runtimePluginId", text(plugin_id)),
                ("file", text(name)),
            ],
        )
    }
}

pub fn state_file_text(
    config: &crate::st_state_files::RuntimeStateFilesConfig,
    plugin_id: &str,
    name: &str,
    api_route: Option<&crate::st_state_files::ApiRouteContext>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let routed = api_route.filter(|route| {
        plugin_id == "api.pi" && name == "models.json" && route.context_window != 0
    });
    if let Some(route) = routed {
        let object = |key: &str, value: JsonValue| {
            JsonValue::Object(BTreeMap::from([(key.to_string(), value)]))
        };
        let window = JsonValue::Number(JsonNumber::Unsigned(route.context_window));
        let model = object(
            "modelOverrides",
            object(&route.model, object("contextWindow", window)),
        );
        return Ok(render(&object("providers", object(&route.provider, model))));
    }
    match config.get(plugin_id).and_then(|files| files.get(name)) {
        Some(value @ JsonValue::Object(_)) => Ok(render(value)),
        _ => Err(StateFileRefusal::StateFileMissing.error(plugin_id, name)),
    }
}

fn render(value: &JsonValue) -> String {
    let mut out = String::new();
    write_json(value, 0, &mut out);
    out.push('\n');
    out
}

fn indent(level: usize, out: &mut String) {
    out.push_str(&"  ".repeat(level));
}

fn write_json(value: &JsonValue, level: usize, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Number(JsonNumber::Signed(n)) => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Unsigned(n)) => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Float(f)) if f.is_finite() => out.push_str(&f.to_string()),
        JsonValue::Number(JsonNumber::Float(_)) => out.push_str("null"),
        JsonValue::String(text) => write_string(text, out),
        JsonValue::Array(items) if items.is_empty() => out.push_str("[]"),
        JsonValue::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                indent(level + 1, out);
                write_json(item, level + 1, out);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            indent(level, out);
            out.push(']');
        }
        JsonValue::Object(map) if map.is_empty() => out.push_str("{}"),
        JsonValue::Object(map) => {
            out.push_str("{\n");
            for (i, (key, item)) in map.iter().enumerate() {
                indent(level + 1, out);
                write_string(key, out);
                out.push_str(": ");
                write_json(item, level + 1, out);
                out.push_str(if i + 1 < map.len() { ",\n" } else { "\n" });
            }
            indent(level, out);
            out.push('}');
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn parse_json_text(
    text: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let source = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if source
        .trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
        .is_empty()
    {
        return Err(fail(ErrorCode::InvalidInput, "empty JSON file", &[]));
    }
    let mut parser = Parser {
        src: source,
        pos: 0,
        keys: Vec::new(),
    };
    parser.document().map_err(|why| {
        let message = format!("invalid JSON: {why} at byte {}", parser.pos);
        fail(ErrorCode::InvalidInput, &message, &[])
    })
}

pub fn read_json_file(
    path: &std::path::Path,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let name = JsonValue::String(path_text(path));
    let bytes = std::fs::read(path).map_err(|why| {
        fail(
            ErrorCode::IoError,
            &format!("cannot read JSON file {}: {why}", path_text(path)),
            &[("path", name.clone())],
        )
    })?;
    parse_json_text(&String::from_utf8_lossy(&bytes)).map_err(|mut err| {
        err.details.insert("path".to_string(), name);
        err
    })
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    keys: Vec<String>,
}

type Parsed<T> = Result<T, String>;

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Parsed<()> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected '{}'", byte as char))
        }
    }

    fn document(&mut self) -> Parsed<JsonValue> {
        let value = self.value()?;
        self.skip_space();
        if self.pos < self.src.len() {
            return Err("unexpected content after the value".to_string());
        }
        Ok(value)
    }

    fn value(&mut self) -> Parsed<JsonValue> {
        enum Frame {
            Array(Vec<JsonValue>),
            Object(BTreeMap<String, JsonValue>),
        }
        let mut stack: Vec<Frame> = Vec::new();

        let mut sealed: Option<JsonValue> = None;
        loop {
            if sealed.is_none() {
                self.skip_space();
                match self.peek() {
                    Some(b'{') => {
                        self.pos += 1;
                        self.skip_space();
                        if self.peek() == Some(b'}') {
                            self.pos += 1;
                            sealed = Some(JsonValue::Object(BTreeMap::new()));
                        } else {
                            let key = self.string()?;
                            self.skip_space();
                            self.expect(b':')?;
                            stack.push(Frame::Object(BTreeMap::new()));
                            self.keys.push(key);
                        }
                    }
                    Some(b'[') => {
                        self.pos += 1;
                        self.skip_space();
                        if self.peek() == Some(b']') {
                            self.pos += 1;
                            sealed = Some(JsonValue::Array(Vec::new()));
                        } else {
                            stack.push(Frame::Array(Vec::new()));
                        }
                    }
                    Some(b'"') => sealed = Some(JsonValue::String(self.string()?)),
                    Some(b't') => sealed = Some(self.word("true", JsonValue::Bool(true))?),
                    Some(b'f') => sealed = Some(self.word("false", JsonValue::Bool(false))?),
                    Some(b'n') => sealed = Some(self.word("null", JsonValue::Null)?),
                    Some(b'-' | b'0'..=b'9') => sealed = Some(self.number()?),
                    Some(_) => return Err("unexpected character".to_string()),
                    None => return Err("unexpected end of input".to_string()),
                }
            }

            while let Some(done) = sealed.take() {
                match stack.last_mut() {
                    None => return Ok(done),
                    Some(Frame::Array(items)) => {
                        items.push(done);
                        self.skip_space();
                        match self.peek() {
                            Some(b',') => {
                                self.pos += 1;
                                break;
                            }
                            Some(b']') => {
                                self.pos += 1;
                                let Some(Frame::Array(closed)) = stack.pop() else {
                                    return Err("expected ',' or ']'".to_string());
                                };
                                sealed = Some(JsonValue::Array(closed));
                            }
                            _ => return Err("expected ',' or ']'".to_string()),
                        }
                    }
                    Some(Frame::Object(map)) => {
                        let Some(key) = self.keys.pop() else {
                            return Err("expected a key".to_string());
                        };
                        if map.contains_key(&key) {
                            return Err("duplicate object key".to_string());
                        }
                        map.insert(key, done);
                        self.skip_space();
                        match self.peek() {
                            Some(b',') => {
                                self.pos += 1;
                                self.skip_space();
                                let next_key = self.string()?;
                                self.skip_space();
                                self.expect(b':')?;
                                self.keys.push(next_key);
                                break;
                            }
                            Some(b'}') => {
                                self.pos += 1;
                                let Some(Frame::Object(closed)) = stack.pop() else {
                                    return Err("expected ',' or '}'".to_string());
                                };
                                sealed = Some(JsonValue::Object(closed));
                            }
                            _ => return Err("expected ',' or '}'".to_string()),
                        }
                    }
                }
            }
        }
    }

    fn word(&mut self, word: &str, value: JsonValue) -> Parsed<JsonValue> {
        if self
            .src
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(word))
        {
            self.pos += word.len();
            Ok(value)
        } else {
            Err("unexpected word".to_string())
        }
    }

    fn string(&mut self) -> Parsed<String> {
        self.expect(b'"')
            .map_err(|_| "expected a string".to_string())?;
        let mut out = String::new();
        loop {
            let start = self.pos;
            while self
                .peek()
                .is_some_and(|b| b != b'"' && b != b'\\' && b >= 0x20)
            {
                self.pos += 1;
            }
            out.push_str(self.src.get(start..self.pos).unwrap_or_default());
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    out.push(self.escape()?);
                }
                Some(_) => return Err("control character in string".to_string()),
                None => return Err("unterminated string".to_string()),
            }
        }
    }

    fn escape(&mut self) -> Parsed<char> {
        let Some(code) = self.peek() else {
            return Err("unterminated escape".to_string());
        };
        self.pos += 1;
        Ok(match code {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.unicode(),
            _ => return Err("invalid escape".to_string()),
        })
    }

    fn hex4(&mut self) -> Parsed<u32> {
        let digits = self.src.get(self.pos..self.pos + 4).unwrap_or_default();
        if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid \\u escape".to_string());
        }
        self.pos += 4;
        u32::from_str_radix(digits, 16).map_err(|_| "invalid \\u escape".to_string())
    }

    fn unicode(&mut self) -> Parsed<char> {
        let first = self.hex4()?;
        let code = match first {
            0xD800..=0xDBFF => {
                if !self
                    .src
                    .get(self.pos..)
                    .is_some_and(|rest| rest.starts_with("\\u"))
                {
                    return Err("lone surrogate in string".to_string());
                }
                self.pos += 2;
                let second = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&second) {
                    return Err("lone surrogate in string".to_string());
                }
                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
            }
            0xDC00..=0xDFFF => return Err("lone surrogate in string".to_string()),
            other => other,
        };
        char::from_u32(code).ok_or_else(|| "invalid \\u escape".to_string())
    }

    fn digits(&mut self) -> Parsed<()> {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err("expected a digit".to_string());
        }
        Ok(())
    }

    fn number(&mut self) -> Parsed<JsonValue> {
        let start = self.pos;
        let negative = self.peek() == Some(b'-');
        if negative {
            self.pos += 1;
        }
        if self.peek() == Some(b'0') {
            self.pos += 1;
        } else {
            self.digits()?;
        }
        let mut integral = true;
        if self.peek() == Some(b'.') {
            integral = false;
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            integral = false;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        let text = self.src.get(start..self.pos).unwrap_or_default();
        let _ = (negative, integral);
        JsonNumber::parse_json_token(text)
            .map(JsonValue::Number)
            .ok_or_else(|| "invalid number".to_string())
    }
}

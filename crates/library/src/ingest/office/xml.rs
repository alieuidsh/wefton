use super::{CODE_CORRUPT, CODE_TIMEOUT, CODE_TOO_LARGE};
use std::time::Instant;

const MAX_XML_DEPTH: usize = 4096;
const MAX_TAG_BYTES: usize = 1024 * 1024;
const MAX_SKIP_BUF: usize = 64 * 1024;

pub(crate) enum XmlEvent<'a> {
    Start { name: &'a str, attrs: &'a str },
    End { name: &'a str },
    Text(String),
}

pub(crate) fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';') else {
            break;
        };
        let body = &rest[1..end];
        let decoded: Option<String> =
            if let Some(num) = body.strip_prefix("#x").or(body.strip_prefix("#X")) {
                u32::from_str_radix(num, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else if let Some(num) = body.strip_prefix('#') {
                num.parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else {
                match body {
                    "amp" => Some("&".into()),
                    "lt" => Some("<".into()),
                    "gt" => Some(">".into()),
                    "quot" => Some("\"".into()),
                    "apos" => Some("'".into()),
                    _ => None,
                }
            };
        if let Some(d) = decoded {
            out.push_str(&d);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn attr_value(attrs: &str, wanted: &str) -> Option<String> {
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        rest = rest.trim_start();
        let eq = rest.find('=')?;
        let name = rest[..eq].trim();
        let after = rest[eq + 1..].trim_start();
        let quote = after.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let close = after[1..].find(quote)?;
        let value = &after[1..1 + close];
        if name == wanted {
            return Some(decode_entities(value));
        }
        rest = &after[close + 2..];
    }
    None
}

pub(crate) fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub(crate) fn prefix_name(name: &str) -> &str {
    name.split_once(':').map_or("", |(p, _)| p)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    Normal,
    Comment,
    Cdata,
    Pi,
    Doctype,
}

pub(crate) struct StreamingXmlScanner {
    pending: String,
    mode: ScanMode,
    stack: Vec<String>,
    deadline: Instant,
    ops_since_clock: usize,
}

impl StreamingXmlScanner {
    pub(crate) fn new(deadline: Instant) -> Self {
        Self {
            pending: String::new(),
            mode: ScanMode::Normal,
            stack: Vec::new(),
            deadline,
            ops_since_clock: 0,
        }
    }

    fn check_deadline(&mut self) -> Result<(), &'static str> {
        self.ops_since_clock += 1;
        if self.ops_since_clock >= 64 {
            self.ops_since_clock = 0;
            if Instant::now() >= self.deadline {
                return Err(CODE_TIMEOUT);
            }
        }
        Ok(())
    }

    pub(crate) fn push_chunk(
        &mut self,
        chunk: &str,
        handler: &mut dyn FnMut(XmlEvent<'_>) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.pending.push_str(chunk);
        self.drain(false, handler)
    }

    pub(crate) fn finish(
        &mut self,
        handler: &mut dyn FnMut(XmlEvent<'_>) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.drain(true, handler)?;
        if self.mode != ScanMode::Normal || !self.pending.is_empty() || !self.stack.is_empty() {
            return Err(CODE_CORRUPT);
        }
        Ok(())
    }

    fn keep_tail(&mut self, keep: usize) {
        if self.pending.len() <= keep {
            return;
        }
        let mut start = self.pending.len() - keep;
        while start < self.pending.len() && !self.pending.is_char_boundary(start) {
            start += 1;
        }
        self.pending.drain(..start);
    }

    fn drain(
        &mut self,
        eof: bool,
        handler: &mut dyn FnMut(XmlEvent<'_>) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let mut consumed = 0usize;
        let result = (|| -> Result<(), &'static str> {
            let mut i = 0usize;
            while i < self.pending.len() {
                self.check_deadline()?;
                let rest = &self.pending[i..];
                match self.mode {
                    ScanMode::Comment => {
                        if let Some(end) = rest.find("-->") {
                            i += end + 3;
                            consumed = i;
                            self.mode = ScanMode::Normal;
                            continue;
                        }
                        if eof {
                            return Err(CODE_CORRUPT);
                        }
                        if rest.len() > MAX_SKIP_BUF {
                            consumed = self.pending.len() - 3;
                            while consumed < self.pending.len()
                                && !self.pending.is_char_boundary(consumed)
                            {
                                consumed += 1;
                            }
                        }
                        break;
                    }
                    ScanMode::Cdata => {
                        if let Some(end) = rest.find("]]>") {
                            if end > 0 {
                                handler(XmlEvent::Text(rest[..end].to_owned()))?;
                            }
                            i += end + 3;
                            consumed = i;
                            self.mode = ScanMode::Normal;
                            continue;
                        }
                        if eof {
                            return Err(CODE_CORRUPT);
                        }
                        if rest.len() > 2 {
                            let mut emit_end = rest.len() - 2;
                            while emit_end > 0 && !rest.is_char_boundary(emit_end) {
                                emit_end -= 1;
                            }
                            if emit_end > 0 {
                                handler(XmlEvent::Text(rest[..emit_end].to_owned()))?;
                                i += emit_end;
                                consumed = i;
                            }
                        }
                        break;
                    }
                    ScanMode::Pi => {
                        if let Some(end) = rest.find("?>") {
                            i += end + 2;
                            consumed = i;
                            self.mode = ScanMode::Normal;
                            continue;
                        }
                        if eof {
                            return Err(CODE_CORRUPT);
                        }
                        if rest.len() > MAX_SKIP_BUF {
                            consumed = self.pending.len() - 1;
                            while consumed < self.pending.len()
                                && !self.pending.is_char_boundary(consumed)
                            {
                                consumed += 1;
                            }
                        }
                        break;
                    }
                    ScanMode::Doctype => {
                        if let Some(end) = rest.find('>') {
                            i += end + 1;
                            consumed = i;
                            self.mode = ScanMode::Normal;
                            continue;
                        }
                        if eof {
                            return Err(CODE_CORRUPT);
                        }
                        if rest.len() > MAX_SKIP_BUF {
                            consumed = self.pending.len();
                        }
                        break;
                    }
                    ScanMode::Normal => {
                        if rest.as_bytes()[0] == b'<' {
                            if !eof && rest.len() < 9 {
                                let maybe_special = rest.starts_with("<")
                                    && (rest.len() == 1
                                        || rest.starts_with("<!")
                                        || rest.starts_with("<?"));
                                if maybe_special
                                    && !rest.starts_with("<!--")
                                    && !rest.starts_with("<![CDATA[")
                                {
                                    break;
                                }
                            }
                            if rest.starts_with("<!--") {
                                i += 4;
                                consumed = i;
                                self.mode = ScanMode::Comment;
                                continue;
                            }
                            if rest.starts_with("<![CDATA[") {
                                i += 9;
                                consumed = i;
                                self.mode = ScanMode::Cdata;
                                continue;
                            }
                            if rest.starts_with("<?") {
                                i += 2;
                                consumed = i;
                                self.mode = ScanMode::Pi;
                                continue;
                            }
                            if rest.starts_with("<!") {
                                i += 2;
                                consumed = i;
                                self.mode = ScanMode::Doctype;
                                continue;
                            }
                            let bytes = rest.as_bytes();
                            let mut j = 1usize;
                            let mut quote: Option<u8> = None;
                            let mut found_end = false;
                            while j < bytes.len() {
                                let c = bytes[j];
                                match quote {
                                    Some(q) => {
                                        if c == q {
                                            quote = None;
                                        }
                                    }
                                    None => {
                                        if c == b'"' || c == b'\'' {
                                            quote = Some(c);
                                        } else if c == b'>' {
                                            found_end = true;
                                            break;
                                        }
                                    }
                                }
                                j += 1;
                            }
                            if !found_end {
                                if eof {
                                    return Err(CODE_CORRUPT);
                                }
                                if rest.len() > MAX_TAG_BYTES {
                                    return Err(CODE_TOO_LARGE);
                                }
                                break;
                            }
                            let inner = rest[1..j].trim();
                            let closing = inner.starts_with('/');
                            let self_closing = !closing && inner.ends_with('/');
                            let body = inner.trim_start_matches('/').trim_end_matches('/');
                            let name_end = body
                                .find(|c: char| c.is_whitespace() || c == '/')
                                .unwrap_or(body.len());
                            let name = &body[..name_end];
                            let attrs = body[name_end..].trim();
                            if name.is_empty() {
                                return Err(CODE_CORRUPT);
                            }
                            if closing {
                                if self.stack.pop().as_deref() != Some(name) {
                                    return Err(CODE_CORRUPT);
                                }
                                handler(XmlEvent::End { name })?;
                            } else {
                                if !self_closing {
                                    if self.stack.len() >= MAX_XML_DEPTH {
                                        return Err(CODE_CORRUPT);
                                    }
                                    self.stack.push(name.to_owned());
                                }
                                handler(XmlEvent::Start { name, attrs })?;
                                if self_closing {
                                    handler(XmlEvent::End { name })?;
                                }
                            }
                            i += j + 1;
                            consumed = i;
                        } else {
                            let next_lt = rest.find('<');
                            let mut end = next_lt.unwrap_or(rest.len());
                            if !eof && next_lt.is_none() {
                                let tail_start = rest.len().saturating_sub(12);
                                if let Some(rel_amp) = rest[tail_start..].rfind('&') {
                                    let amp_at = tail_start + rel_amp;
                                    if !rest[amp_at..].contains(';') {
                                        end = amp_at;
                                    }
                                }
                            }
                            if end == 0 {
                                break;
                            }
                            let decoded = decode_entities(&rest[..end]);
                            if !decoded.is_empty() {
                                handler(XmlEvent::Text(decoded))?;
                            }
                            i += end;
                            consumed = i;
                        }
                    }
                }
            }
            Ok(())
        })();
        if consumed > 0 {
            self.pending.drain(..consumed);
        } else if !eof
            && matches!(self.mode, ScanMode::Comment | ScanMode::Pi)
            && self.pending.len() > MAX_SKIP_BUF
        {
            self.keep_tail(3);
        }
        result
    }
}

pub(crate) fn scan_xml(
    xml: &str,
    deadline: Instant,
    handler: &mut dyn FnMut(XmlEvent<'_>) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if Instant::now() >= deadline {
        return Err(CODE_TIMEOUT);
    }
    let mut scanner = StreamingXmlScanner::new(deadline);
    scanner.push_chunk(xml, handler)?;
    scanner.finish(handler)
}

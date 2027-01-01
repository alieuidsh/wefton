use super::*;

/// Sentinel for a gateway usage count that was not reported. Real token
/// counts never reach `u64::MAX` (the accounting cap is 2^53-1), so this
/// value unambiguously means "not reported", never a zero count.
pub(crate) const USAGE_MISSING: u64 = u64::MAX;

/// Upper bound on gateway usage payload bytes inspected for one turn.
pub const MAX_GATEWAY_USAGE_BYTES: usize = 64 * 1024;

/// Per-response token counters from one gateway response, if the upstream
/// reported any. `None` from [`parse_gateway_usage_for_turn`] means the
/// response carried no usage (unknown), never a zero. Counters are that
/// response's own values, never a running total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayTurnUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

/// Parse one gateway response's usage for exact per-turn attribution.
/// Returns `None` when the response carries no usage. Bounded: payloads
/// past [`MAX_GATEWAY_USAGE_BYTES`] count as not reported. The money
/// books do not use this bound: they settle from the full parse.
pub fn parse_gateway_usage_for_turn(v: &Value, api: ApiFormat) -> Option<GatewayTurnUsage> {
    let len = serde_json::to_vec(v)
        .map(|body| body.len())
        .unwrap_or(usize::MAX);
    if len > MAX_GATEWAY_USAGE_BYTES {
        return None;
    }
    let parsed = parse_usage(v, api);
    let known = |count: u64| (count != USAGE_MISSING).then_some(count);
    let usage = GatewayTurnUsage {
        input: known(parsed.input),
        output: known(parsed.output),
        cache_read: known(parsed.cached),
        cache_write: known(parsed.cache_creation),
    };
    (usage.input.is_some()
        || usage.output.is_some()
        || usage.cache_read.is_some()
        || usage.cache_write.is_some())
    .then_some(usage)
}

/// Account for the bounded response to a direct diagnostic request using
/// the same cache and cost rules as a relayed request.
pub fn diagnostic_usage(v: &Value, api: ApiFormat) -> Option<crate::budget::ReportedUsage> {
    recorded_usage(&parse_usage(v, api))
}

/// The provider's numbers from one parsed body, when it named any:
/// `None` means no usage was seen, never a zero.
pub(super) fn recorded_usage(parsed: &Usage) -> Option<crate::budget::ReportedUsage> {
    let known = |count: u64| (count != USAGE_MISSING).then_some(count);
    let cache_read = known(parsed.cached);
    let usage = crate::budget::ReportedUsage {
        // Cached input is its own heading; some formats fold it into the
        // input, where it comes out again.
        input: known(parsed.input).map(|input| match cache_read {
            Some(cached) if parsed.cached_in_input => input.saturating_sub(cached),
            _ => input,
        }),
        output: known(parsed.output),
        cache_read,
        cache_write: known(parsed.cache_creation),
        cost: known(parsed.cost),
    };
    usage.any().then_some(usage)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Usage {
    pub(super) input: u64,
    pub(super) output: u64,

    pub(super) cached: u64,

    pub(super) cache_creation: u64,
    /// The input figure holds the cached part too.
    pub(super) cached_in_input: bool,
    /// The cost the answer itself names, in billionths of its unit.
    pub(super) cost: u64,
}

impl Default for Usage {
    fn default() -> Self {
        Self {
            input: USAGE_MISSING,
            output: USAGE_MISSING,
            cached: USAGE_MISSING,
            cache_creation: USAGE_MISSING,
            cached_in_input: false,
            cost: USAGE_MISSING,
        }
    }
}

impl Usage {
    /// Take over every figure a later sighting names; one it does not name
    /// keeps the earlier value.
    fn merge(&mut self, later: Usage) {
        for (kept, seen) in [
            (&mut self.input, later.input),
            (&mut self.output, later.output),
            (&mut self.cached, later.cached),
            (&mut self.cache_creation, later.cache_creation),
            (&mut self.cost, later.cost),
        ] {
            if seen != USAGE_MISSING {
                *kept = seen;
            }
        }
        self.cached_in_input = later.cached_in_input;
    }
}

/// The usage an Anthropic stream opens with. Its output figure is only a
/// first token or two, never what the answer will have cost.
fn start_usage(message: &Value) -> Usage {
    Usage {
        output: USAGE_MISSING,
        ..parse_usage(message, ApiFormat::Anthropic)
    }
}

pub(super) fn parse_usage(v: &Value, api: ApiFormat) -> Usage {
    let usage = v.get("usage");
    // A response with no usage counts as not reported, never 0: missing
    // counts use USAGE_MISSING so per-turn attribution stays unknown.
    let field = |name: &str| -> u64 {
        usage
            .and_then(|u| u.get(name))
            .and_then(|t| t.as_u64())
            .unwrap_or(USAGE_MISSING)
    };
    // Only a plain, sane number is a cost; anything else is not reported.
    let cost = usage
        .and_then(|u| u.get("cost"))
        .and_then(Value::as_f64)
        .filter(|cost| (0.0..=1_000_000.0).contains(cost))
        .map_or(USAGE_MISSING, |cost| (cost * 1e9).round() as u64);
    match api {
        ApiFormat::Openai => Usage {
            cached_in_input: true,
            cost,
            input: usage
                .and_then(|u| u.get("prompt_tokens").or_else(|| u.get("input_tokens")))
                .and_then(|t| t.as_u64())
                .unwrap_or(USAGE_MISSING),
            output: usage
                .and_then(|u| {
                    u.get("completion_tokens")
                        .or_else(|| u.get("output_tokens"))
                })
                .and_then(|t| t.as_u64())
                .unwrap_or(USAGE_MISSING),
            cached: usage
                .and_then(|u| {
                    u.get("prompt_tokens_details")
                        .or_else(|| u.get("input_tokens_details"))
                })
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|t| t.as_u64())
                .unwrap_or(USAGE_MISSING),
            cache_creation: USAGE_MISSING,
        },
        ApiFormat::Anthropic => {
            // Every field is its own number: one the answer does not
            // report stays Unknown, never 0 and never the sum of other
            // fields; settle substitutes the estimate for it. In
            // particular a cache-only report leaves the input Unknown.
            Usage {
                cached_in_input: false,
                cost,
                input: field("input_tokens"),
                output: field("output_tokens"),
                cached: field("cache_read_input_tokens"),
                cache_creation: field("cache_creation_input_tokens"),
            }
        }
    }
}

#[derive(Default)]
pub(super) struct SseUsageScanner {
    pending: Vec<u8>,
    pending_reservation: crate::translate_stream::EventReservation,
    scan_at: usize,
    line_start: usize,
    data: Vec<String>,
    pub(super) usage: Usage,

    pub(super) response_id: Option<String>,
    pub(super) conversation_id: Option<String>,

    /// A direct-stream error event was observed: the worker must fail the
    /// attempt even though the bytes forwarded identically.
    pub(super) error_seen: bool,

    /// A terminal event was observed (`[DONE]`, `message_stop`,
    /// `response.completed`, a finish reason): the answer came whole.
    pub(super) terminal: bool,

    /// An unfinished event outgrew the buffer and was dropped after one
    /// usage look: the drop is never silent, and what it may have held
    /// stays Unknown, never a zero.
    pub(super) skipped: bool,
    skipping: bool,
    skip_line_non_cr: bool,
}

/// Bytes of one unfinished SSE event the scanner holds: past this the
/// event is looked at once for a complete usage object, then dropped.
const MAX_SSE_PENDING_BYTES: usize = crate::translate_stream::MAX_PENDING_BYTES;

impl SseUsageScanner {
    /// Feed raw upstream bytes. An SSE event may span several `data:`
    /// lines, which join with `\n` before parsing, so a JSON object split
    /// across data lines still parses; a final unterminated event is
    /// parsed at `finish`.
    pub(super) fn feed(&mut self, chunk: &[u8]) -> bool {
        for part in chunk.chunks(65536) {
            self.feed_part(part);
        }
        true
    }

    fn feed_part(&mut self, mut chunk: &[u8]) {
        loop {
            if self.skipping {
                let mut end = 0;
                for &byte in chunk {
                    end += 1;
                    if byte == b'\n' {
                        if !self.skip_line_non_cr {
                            self.skipping = false;
                            break;
                        }
                        self.skip_line_non_cr = false;
                    } else if byte != b'\r' {
                        self.skip_line_non_cr = true;
                    }
                }
                chunk = &chunk[end..];
                if self.skipping || chunk.is_empty() {
                    return;
                }
            }
            if !self.pending_reservation.extend(&mut self.pending, chunk) {
                self.scan_oversized_pending();
                self.skip_line_non_cr = self.pending[self.line_start..].iter().any(|b| *b != b'\r');
                self.pending = Vec::new();
                self.pending_reservation.release();
                self.data.clear();
                self.scan_at = 0;
                self.line_start = 0;
                self.skipping = true;
                continue;
            }
            break;
        }
        while self.scan_at < self.pending.len() {
            let at = self.scan_at;
            self.scan_at += 1;
            if self.pending[at] != b'\n' {
                continue;
            }
            let mut line = &self.pending[self.line_start..at];
            if line.ends_with(b"\r") {
                line = &line[..line.len() - 1];
            }
            self.line_start = self.scan_at;
            if line.is_empty() {
                let event: Vec<u8> = self.pending.drain(..self.scan_at).collect();
                self.scan_at = 0;
                self.line_start = 0;
                self.scan_event(&event);
            }
        }
        if self.pending.is_empty() {
            self.pending = Vec::new();
            self.pending_reservation.release();
        } else if self.pending.len() > MAX_SSE_PENDING_BYTES {
            self.scan_oversized_pending();
            self.skip_line_non_cr = self.pending[self.line_start..].iter().any(|b| *b != b'\r');
            self.pending = Vec::new();
            self.pending_reservation.release();
            self.scan_at = 0;
            self.line_start = 0;
            self.data.clear();
            self.skipping = true;
        }
    }

    /// One look at an overgrown unfinished event before it is dropped:
    /// a complete usage object in it counts, anything else stays
    /// Unknown. Marks `skipped` so the drop is never silent.
    fn scan_oversized_pending(&mut self) {
        self.skipped = true;
        let mut payloads: Vec<String> = Vec::new();
        for line in self.pending.split(|b| *b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(rest) = line.strip_prefix(b"data:") else {
                continue;
            };
            let rest = rest.strip_prefix(b" ").unwrap_or(rest);
            payloads.push(String::from_utf8_lossy(rest).into_owned());
        }
        if payloads.is_empty() {
            return;
        }
        // A usage object split across data lines counts when the
        // buffered lines already hold it whole; otherwise each buffered
        // line counts alone.
        let joined = payloads.join("\n");
        if let Ok(event) = serde_json::from_str::<Value>(joined.trim_start()) {
            self.merge_event_usage(&event);
        } else {
            for payload in &payloads {
                if let Ok(event) = serde_json::from_str::<Value>(payload.trim_start()) {
                    self.merge_event_usage(&event);
                }
            }
        }
    }

    /// Fold one parsed event's usage in, known fields only: never
    /// clobber an earlier sighting with Unknown. Same sources as
    /// `scan_data` (Anthropic typed events, OpenAI typeless chunks and
    /// responses), without its terminal and error signals: an
    /// unfinished event proves no ending.
    fn merge_event_usage(&mut self, event: &Value) {
        let (source, api) = match event.get("type").and_then(|t| t.as_str()) {
            Some("message_start") => match event.get("message") {
                Some(message) => (message, ApiFormat::Anthropic),
                None => return,
            },
            Some("message_delta") => (event, ApiFormat::Anthropic),
            Some("response.completed" | "response.incomplete" | "response.failed") => {
                match event.get("response") {
                    Some(response) => (response, ApiFormat::Openai),
                    None => return,
                }
            }
            None => (event, ApiFormat::Openai),
            _ => return,
        };
        let found = parse_usage(source, api);
        self.usage.merge(found);
    }

    /// Parse any trailing unterminated event at stream end.
    pub(super) fn finish(&mut self) {
        if self.pending.is_empty() && self.data.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        self.pending_reservation.release();
        if self.skipping {
            return;
        }
        for line in pending.split(|b| *b == b'\n') {
            self.push_data_line(line);
        }
        self.flush_data();
    }

    fn scan_event(&mut self, event: &[u8]) {
        for line in event.split(|b| *b == b'\n') {
            self.push_data_line(line);
        }
        self.flush_data();
    }

    fn push_data_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(rest) = line.strip_prefix(b"data:") else {
            return;
        };
        let rest = rest.strip_prefix(b" ").unwrap_or(rest);
        self.data.push(String::from_utf8_lossy(rest).into_owned());
    }

    fn flush_data(&mut self) {
        if self.data.is_empty() {
            return;
        }
        let payloads = std::mem::take(&mut self.data);
        let joined = payloads.join("\n");
        self.scan_data(&joined, &payloads);
    }

    fn scan_data(&mut self, text: &str, payloads: &[String]) {
        if text.trim() == "[DONE]" {
            self.terminal = true;
            return;
        }
        let Ok(event) = serde_json::from_str::<Value>(text.trim_start()) else {
            // Not one object: look at what was read line by line
            // instead; a complete usage object on one line still
            // counts, anything else stays Unknown.
            for payload in payloads {
                if let Ok(event) = serde_json::from_str::<Value>(payload.trim_start()) {
                    self.merge_event_usage(&event);
                }
            }
            return;
        };
        if event.get("type").and_then(|t| t.as_str()) == Some("message_stop") {
            self.terminal = true;
        }
        if event
            .get("choices")
            .and_then(|c| c.as_array())
            .is_some_and(|choices| {
                choices
                    .iter()
                    .any(|c| c.get("finish_reason").is_some_and(|f| !f.is_null()))
            })
        {
            self.terminal = true;
        }
        // A direct error event fails the attempt even though its bytes
        // forward identically. A null `error` beside an answer is an
        // ordinary event, not an error.
        if event.get("type").and_then(|t| t.as_str()) == Some("error")
            || event.get("error").is_some_and(|error| !error.is_null())
        {
            self.error_seen = true;
        }
        match event.get("type").and_then(|t| t.as_str()) {
            Some("message_start") => {
                if let Some(message) = event.get("message") {
                    self.usage = start_usage(message);
                }
            }
            Some("message_delta") => {
                // Every present correction applies: an output-only
                // correction keeps the earlier input and cache counts, and
                // an input correction replaces a stale value.
                let delta = parse_usage(&event, ApiFormat::Anthropic);
                self.usage.merge(delta);
            }

            Some("response.completed" | "response.incomplete") => {
                self.terminal = true;
                if let Some(response) = event.get("response") {
                    self.usage = parse_usage(response, ApiFormat::Openai);
                }
            }
            Some("response.created") => {
                if let Some(response) = event.get("response") {
                    for created in created_state_ids(response, StateKind::Response) {
                        match created.kind {
                            StateKind::Response => self.response_id = Some(created.id),
                            StateKind::Conversation => self.conversation_id = Some(created.id),
                        }
                    }
                }
            }
            Some("response.failed") => {
                if let Some(response) = event.get("response") {
                    self.usage = parse_usage(response, ApiFormat::Openai);
                }
            }
            // Typeless chunks are OpenAI style: capture trailing usage when
            // present (translated OpenAI-upstream streams).
            None => {
                let chunk_usage = parse_usage(&event, ApiFormat::Openai);
                self.usage.merge(chunk_usage);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routebig_usage_scanner_pending_budget_is_released() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let total = Arc::new(AtomicUsize::new(0));
        let mut first = SseUsageScanner::default();
        let mut second = SseUsageScanner::default();
        first.pending_reservation =
            crate::translate_stream::EventReservation::new(total.clone(), 30);
        second.pending_reservation =
            crate::translate_stream::EventReservation::new(total.clone(), 30);
        assert!(first.feed(b"data: partial-event"));
        assert!(second.feed(b"data: partial-event"));
        assert!(second.skipping);
        assert!(first.feed(b"\n\n"));
        first.finish();
        drop(first);
        drop(second);
        assert_eq!(total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn rvq_probe_busy_scanner_many_keepalives() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let mut scan = SseUsageScanner {
                    pending_reservation: crate::translate_stream::EventReservation::new(
                        Arc::new(AtomicUsize::new(0)),
                        0,
                    ),
                    ..Default::default()
                };
                let chunk = b":\n\n".repeat(21800);
                scan.feed(&chunk);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn routebig_scanner_recovers_after_busy_event() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        let mut scan = SseUsageScanner {
            pending_reservation: crate::translate_stream::EventReservation::new(
                Arc::new(AtomicUsize::new(0)),
                80,
            ),
            ..Default::default()
        };
        scan.feed(b"data: ");
        scan.feed(&[b'x'; 100]);
        scan.feed(
            b"\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\n\n",
        );
        scan.feed(b"data: [DONE]\n\n");
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
        assert!(scan.terminal);
    }

    #[test]
    fn test_parse_usage_openai_shapes() {
        let chat = serde_json::json!({"usage": {"prompt_tokens": 3, "completion_tokens": 4}});
        assert_eq!(
            parse_usage(&chat, ApiFormat::Openai),
            Usage {
                input: 3,
                output: 4,
                cached: USAGE_MISSING,
                cache_creation: USAGE_MISSING,
                cached_in_input: true,
                cost: USAGE_MISSING,
            }
        );
        let systemone = serde_json::json!({"usage": {"input_tokens": 5, "output_tokens": 6}});
        let u = parse_usage(&systemone, ApiFormat::Openai);
        assert_eq!((u.input, u.output), (5, 6));
        assert_eq!(
            parse_usage(&serde_json::json!({}), ApiFormat::Openai),
            Usage {
                cached_in_input: true,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn test_parse_usage_anthropic_keeps_each_field() {
        let v = serde_json::json!({"usage": {
            "input_tokens": 10, "output_tokens": 5,
            "cache_read_input_tokens": 100, "cache_creation_input_tokens": 20
        }});
        assert_eq!(
            parse_usage(&v, ApiFormat::Anthropic),
            Usage {
                input: 10,
                output: 5,
                cached: 100,
                cache_creation: 20,
                cached_in_input: false,
                cost: USAGE_MISSING,
            }
        );
        // A cache-only report leaves the input Unknown: never 0 and
        // never the sum of the cache fields.
        let cache_only = serde_json::json!({"usage": {"cache_read_input_tokens": 1}});
        assert_eq!(
            parse_usage(&cache_only, ApiFormat::Anthropic),
            Usage {
                input: USAGE_MISSING,
                output: USAGE_MISSING,
                cached: 1,
                cache_creation: USAGE_MISSING,
                cached_in_input: false,
                cost: USAGE_MISSING,
            }
        );
    }

    #[test]
    fn test_gateway_usage_for_turn_cap_at_and_over() {
        // Bounded parsing: past the cap counts as not reported, at the cap parses.
        let big = "x".repeat(MAX_GATEWAY_USAGE_BYTES + 1);
        let over = serde_json::json!({"usage": {"prompt_tokens": 1}, "note": big});
        assert_eq!(parse_gateway_usage_for_turn(&over, ApiFormat::Openai), None);
        let mut pad_len = MAX_GATEWAY_USAGE_BYTES.saturating_sub(200);
        let at_cap = loop {
            let candidate = serde_json::json!({
                "usage": {"prompt_tokens": 2, "completion_tokens": 3},
                "note": "x".repeat(pad_len),
            });
            let len = serde_json::to_vec(&candidate)
                .map(|body| body.len())
                .unwrap_or(usize::MAX);
            if len <= MAX_GATEWAY_USAGE_BYTES {
                break candidate;
            }
            pad_len = pad_len.saturating_sub(512);
        };
        let usage =
            parse_gateway_usage_for_turn(&at_cap, ApiFormat::Openai).expect("at cap parses");
        assert_eq!((usage.input, usage.output), (Some(2), Some(3)));
    }

    #[test]
    fn test_sse_scanner_handles_events_split_across_chunks() {
        let mut scan = SseUsageScanner::default();
        let stream = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":42}}\n\n";

        for piece in stream.as_bytes().chunks(5) {
            scan.feed(piece);
        }
        assert_eq!(scan.usage.input, 7);
        assert_eq!(scan.usage.output, 42);
    }

    #[test]
    fn test_sse_scanner_captures_openai_chunk_usage() {
        let mut scan = SseUsageScanner::default();
        scan.feed(b"data: {\"id\":\"c\",\"choices\":[{\"delta\":{}}]}\n\n");
        assert_eq!(
            (scan.usage.input, scan.usage.output),
            (USAGE_MISSING, USAGE_MISSING)
        );
        scan.feed(
            b"data: {\"id\":\"c\",\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":6}}\n\n",
        );
        assert_eq!((scan.usage.input, scan.usage.output), (8, 6));
    }

    #[test]
    fn test_sse_scanner_oversized_event_keeps_complete_usage_and_reports_skip() {
        let mut scan = SseUsageScanner::default();
        // A usage event split over chunks, overgrowing the buffer
        // without its closing blank line: what was read is looked at
        // first, and the complete usage object in it counts.
        let usage_line =
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\n";
        let padding = format!("data: {}", "p".repeat(MAX_SSE_PENDING_BYTES));
        for piece in usage_line
            .chunks(7)
            .chain(padding.as_bytes().chunks(65_537))
        {
            scan.feed(piece);
        }
        assert!(scan.skipped, "the drop must never be silent");
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
        // The rest of the stream still scans: the terminal event ends
        // it, and the recovered usage is kept, not clobbered.
        scan.feed(b"\n\ndata: [DONE]\n\n");
        assert!(scan.terminal);
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
    }

    #[test]
    fn test_sse_scanner_unparsable_event_still_counts_line_usage() {
        let mut scan = SseUsageScanner::default();
        // One event whose lines do not read as one object: the complete
        // usage object on the first line still counts.
        scan.feed(
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\ndata: not-json{{{trailing\n\n",
        );
        assert!(!scan.skipped);
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
        assert!(!scan.terminal);
    }

    #[test]
    fn test_sse_scanner_oversized_event_without_usage_stays_unknown() {
        let mut scan = SseUsageScanner::default();
        let padding = format!("data: {}", "q".repeat(MAX_SSE_PENDING_BYTES + 8));
        scan.feed(padding.as_bytes());
        assert!(scan.skipped, "the drop must never be silent");
        assert_eq!(
            (scan.usage.input, scan.usage.output),
            (USAGE_MISSING, USAGE_MISSING)
        );
        // No terminal event arrived whole: an unfinished event proves
        // no ending.
        assert!(!scan.terminal);
    }
}

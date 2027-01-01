//! SSE stream translators between Anthropic and OpenAI event shapes.
//!
//! [`AnthropicToOpenAiStream`] turns an Anthropic event stream into OpenAI
//! chat-completion chunks; [`OpenAiToAnthropicStream`] does the reverse.
//! Both are incremental (`feed` per upstream byte chunk, `finish` at end of
//! stream) so translated streams stay streaming: the first output event is
//! emitted from the first upstream event, not after the full body.
//!
//! Counting follows the non-streaming converter: unrecognised events and
//! fields are skipped and counted ([`dropped_fields`](AnthropicToOpenAiStream::dropped_fields)),
//! never guessed. An upstream `error` event becomes an error event in the
//! client format and marks [`saw_error`](AnthropicToOpenAiStream::saw_error)
//! so the caller can fail the provider over. An upstream that ends
//! without its completion event (`message_stop` / `[DONE]`) is signalled
//! as an error the same way: a truncated stream is a failure, never a
//! synthesized success.

use crate::config::ApiFormat;
use crate::provider_error::ProviderFault;
use crate::translate::{anthropic_stop_reason, openai_finish_reason};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// Maximum size of a single SSE event, including its framing.
pub(crate) const MAX_PENDING_BYTES: usize = 16 << 20;

const MAX_SHARED_EVENT_BYTES: usize = 64 << 20;

pub(crate) struct EventReservation {
    total: Arc<AtomicUsize>,
    limit: usize,
    held: usize,
}

impl EventReservation {
    fn shared() -> Self {
        static TOTAL: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
        Self::new(
            TOTAL.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone(),
            MAX_SHARED_EVENT_BYTES,
        )
    }

    pub(crate) fn new(total: Arc<AtomicUsize>, limit: usize) -> Self {
        Self {
            total,
            limit,
            held: 0,
        }
    }

    fn grow_to(&mut self, size: usize) -> bool {
        let extra = size.saturating_sub(self.held);
        if self
            .total
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(extra).filter(|next| *next <= self.limit)
            })
            .is_err()
        {
            return false;
        }
        self.held += extra;
        true
    }

    pub(crate) fn release(&mut self) {
        self.total.fetch_sub(self.held, Ordering::AcqRel);
        self.held = 0;
    }

    pub(crate) fn extend(&mut self, pending: &mut Vec<u8>, chunk: &[u8]) -> bool {
        let Some(required) = pending.len().checked_add(chunk.len()) else {
            return false;
        };
        if required > pending.capacity()
            && (!self.grow_to(required)
                || pending.try_reserve_exact(required - pending.len()).is_err()
                || !self.grow_to(pending.capacity()))
        {
            return false;
        }
        pending.extend_from_slice(chunk);
        true
    }
}

impl Default for EventReservation {
    fn default() -> Self {
        Self::shared()
    }
}

impl Drop for EventReservation {
    fn drop(&mut self) {
        self.release();
    }
}

/// The UTF-8 byte-order mark, taken off once at the start of a stream.
const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// The answer shape one stream frame must have to pass: only what is known
/// to be good goes on. Shared by direct and translated streams (the one
/// judging function) and by the non-stream 200 gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerShape {
    /// Chat-completions style (`chat/completions`, `completions`): typeless
    /// chunks with a `choices` list.
    Chat,
    /// Responses style (`responses`): typed answer events.
    Responses,
    /// Anthropic messages style (`messages`): typed message events.
    Anthropic,
    /// Any other endpoint, and state lookups: any JSON object that holds
    /// no error.
    Other,
}

/// One frame's verdict from [`judge_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameVerdict {
    /// An answer of this route's API: goes on byte for byte.
    Pass,
    /// A well-formed object of an unknown type without any error in it:
    /// dropped and counted, the stream goes on.
    Drop,
    /// Everything else: the stream ends with our fault frame (or a 200
    /// body becomes our fault).
    Fault,
}

/// The closed list of the Responses API's answer events. `response.failed`
/// is deliberately absent: it always ends the stream with our frame.
/// `response.incomplete` passes only without an error in it.
const RESPONSES_ANSWER_EVENTS: &[&str] = &[
    "response.created",
    "response.queued",
    "response.in_progress",
    "response.completed",
    "response.incomplete",
    "response.output_item.added",
    "response.output_item.done",
    "response.content_part.added",
    "response.content_part.done",
    "response.output_text.delta",
    "response.output_text.annotation.added",
    "response.output_text.done",
    "response.function_call_arguments.delta",
    "response.function_call_arguments.done",
    "response.refusal.delta",
    "response.refusal.done",
    "response.audio.delta",
    "response.audio.done",
    "response.audio_transcript.delta",
    "response.audio_transcript.done",
    "response.code_interpreter_call.in_progress",
    "response.code_interpreter_call.interpreting",
    "response.code_interpreter_call.completed",
    "response.file_search_call.in_progress",
    "response.file_search_call.searching",
    "response.file_search_call.completed",
    "response.mcp_call.in_progress",
    "response.mcp_call.completed",
    "response.mcp_call.failed",
    "response.code_interpreter_call_code.delta",
    "response.code_interpreter_call_code.done",
    "response.mcp_call_arguments.delta",
    "response.mcp_call_arguments.done",
    "response.mcp_list_tools.in_progress",
    "response.mcp_list_tools.completed",
    "response.mcp_list_tools.failed",
    "response.web_search_call.in_progress",
    "response.web_search_call.searching",
    "response.web_search_call.completed",
    "response.image_generation_call.in_progress",
    "response.image_generation_call.generating",
    "response.image_generation_call.partial_image",
    "response.image_generation_call.completed",
    "response.reasoning_summary_part.added",
    "response.reasoning_summary_part.done",
    "response.reasoning_summary_text.delta",
    "response.reasoning_summary_text.done",
    "response.reasoning_text.delta",
    "response.reasoning_text.done",
    "response.custom_tool_call_input.delta",
    "response.custom_tool_call_input.done",
];

/// The Anthropic message stream events that pass.
const ANTHROPIC_STREAM_EVENTS: &[&str] = &[
    "message_start",
    "content_block_start",
    "content_block_delta",
    "content_block_stop",
    "message_delta",
    "message_stop",
    "ping",
];

/// Judge one SSE data payload: `[DONE]` passes; a JSON object passes only
/// with this route's answer form; a well-formed object of an unknown type
/// without any error is dropped and counted; everything else (no JSON, no
/// object, cut off, an error in it, `response.failed`, `response.incomplete`
/// with an error, an array) becomes our fault frame. The parsed object is
/// returned with the verdict so callers judge and read it once.
pub fn judge_frame(shape: AnswerShape, payload: &str) -> (FrameVerdict, Option<Value>) {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return (FrameVerdict::Drop, None);
    }
    if trimmed == "[DONE]" {
        return (FrameVerdict::Pass, None);
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => {
            let mut verdict = judge_value(shape, &value);
            // Some providers omit choices on the final accounting chunk.
            // A standalone non-stream answer still needs choices.
            if shape == AnswerShape::Chat
                && verdict == FrameVerdict::Drop
                && value.get("choices").is_none()
                && value.get("type").is_none()
                && value
                    .get("object")
                    .is_none_or(|kind| kind == "chat.completion.chunk")
                && value.get("usage").is_some_and(|usage| {
                    ["prompt_tokens", "completion_tokens", "total_tokens"]
                        .iter()
                        .any(|field| usage.get(*field).is_some_and(Value::is_u64))
                })
            {
                verdict = FrameVerdict::Pass;
            }
            let kept = value.is_object().then_some(value);
            (verdict, kept)
        }
        Err(_) => (FrameVerdict::Fault, None),
    }
}

/// Whether a JSON object holds an error in it, on every route: a non-null
/// `error` member, `type` of `error`, `object` of `error`, a
/// `response.failed`, an error in the first choice, or an error nested in `response.error` (a
/// `response.incomplete` with an error faults; without one it is an
/// answer). `error` missing or null is no error.
fn has_error_in_it(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("error").is_some_and(|error| !error.is_null())
        || obj.get("type").and_then(Value::as_str) == Some("error")
        || obj.get("object").and_then(Value::as_str) == Some("error")
        || obj
            .get("choices")
            .and_then(Value::as_array)
            .is_some_and(|choices| {
                choices
                    .iter()
                    .any(|choice| choice.get("error").is_some_and(|error| !error.is_null()))
            })
        || obj.get("type").and_then(Value::as_str) == Some("response.failed")
        || obj
            .get("response")
            .and_then(|response| response.get("error"))
            .is_some_and(|error| !error.is_null())
}

fn client_fault(fault: &ProviderFault, api: ApiFormat) -> Value {
    match api {
        ApiFormat::Openai => fault.openai(),
        ApiFormat::Anthropic => fault.anthropic(),
    }
}

/// Judge one parsed value: only an object reaches the shape test, and only
/// without an error in it.
pub fn judge_value(shape: AnswerShape, value: &Value) -> FrameVerdict {
    let Value::Object(obj) = value else {
        return FrameVerdict::Fault;
    };
    if has_error_in_it(obj) {
        return FrameVerdict::Fault;
    }
    match shape {
        AnswerShape::Chat => match obj.get("choices") {
            Some(Value::Array(choices)) => {
                if choices
                    .iter()
                    .any(|choice| choice.get("error").is_some_and(|error| !error.is_null()))
                {
                    FrameVerdict::Fault
                } else if choices.is_empty() && obj.get("usage").is_none() {
                    FrameVerdict::Drop
                } else {
                    FrameVerdict::Pass
                }
            }
            _ => FrameVerdict::Drop,
        },
        AnswerShape::Responses => match obj.get("type").and_then(Value::as_str) {
            // `response.failed` and a `response.incomplete` with an error
            // faulted above, on every route; what reaches here is clean.
            Some(name) if RESPONSES_ANSWER_EVENTS.contains(&name) => FrameVerdict::Pass,
            _ => FrameVerdict::Drop,
        },
        AnswerShape::Anthropic => match obj.get("type").and_then(Value::as_str) {
            Some(name) if ANTHROPIC_STREAM_EVENTS.contains(&name) => FrameVerdict::Pass,
            _ => FrameVerdict::Drop,
        },
        AnswerShape::Other => FrameVerdict::Pass,
    }
}

/// Whether a parsed non-stream 200 body has the form of an answer of its
/// API, judged in the upstream's own format: chat answers carry `choices`,
/// Anthropic answers are `type message`, Responses answers are response
/// objects, anything else is any object without an error in it.
pub fn is_answer_body(shape: AnswerShape, value: &Value) -> bool {
    let Value::Object(obj) = value else {
        return false;
    };
    if has_error_in_it(obj) {
        return false;
    }
    match shape {
        AnswerShape::Chat => judge_value(AnswerShape::Chat, value) == FrameVerdict::Pass,
        AnswerShape::Anthropic => obj.get("type").and_then(Value::as_str) == Some("message"),
        AnswerShape::Responses => {
            obj.get("object").and_then(Value::as_str) == Some("response")
                || matches!(
                    obj.get("status").and_then(Value::as_str),
                    Some("completed" | "incomplete")
                )
                || obj.get("output").is_some_and(Value::is_array)
        }
        AnswerShape::Other => true,
    }
}

/// Split complete SSE lines off the front of `pending`: lines end at CR, LF,
/// or CRLF. Returns `(line_start, line_end, segment_end)` per line — the
/// line without its ending, and the end of line plus ending — with the total
/// bytes consumed. Keep a trailing CR on a nonempty line for a possible
/// LF. On a blank line the event is complete already, even if the sender
/// waits for a response before sending another byte.
fn split_lines(pending: &[u8]) -> (Vec<(usize, usize, usize)>, usize) {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut at = 0usize;
    while at < pending.len() {
        match pending[at] {
            b'\n' => {
                let mut end = at;
                if end > start && pending[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push((start, end, at + 1));
                at += 1;
                start = at;
            }
            b'\r' => {
                if at + 1 < pending.len() && pending[at + 1] == b'\n' {
                    lines.push((start, at, at + 2));
                    at += 2;
                    start = at;
                } else if at + 1 == pending.len() && at != start {
                    break;
                } else {
                    lines.push((start, at, at + 1));
                    at += 1;
                    start = at;
                }
            }
            _ => {
                at += 1;
            }
        }
    }
    (lines, start)
}

/// Take the BOM off the front of a stream buffer once. Returns false while
/// the first bytes may still become a BOM split across chunks.
fn strip_bom_start(pending: &mut Vec<u8>, done: &mut bool) -> bool {
    if *done {
        return true;
    }
    if pending.starts_with(&BOM) {
        pending.drain(..BOM.len());
        *done = true;
        return true;
    }
    if !pending.is_empty() && BOM.starts_with(&pending[..]) {
        return false;
    }
    *done = true;
    true
}

/// Split a byte stream into SSE events. Only `data:` payloads matter: both
/// wire formats repeat the event type inside the JSON, so `event:`/`id:`
/// lines and comments are ignored. Multi-line `data:` bodies are joined
/// with `\n` per the SSE specification.
///
/// The in-progress event (parsed payloads plus raw residue) persists
/// across feeds, so a chunk boundary anywhere in the stream loses
/// nothing. The size guard covers the whole in-progress event: an event
/// past the cap ends the stream with a fault.
#[derive(Default)]
struct SseSplit {
    pending: Vec<u8>,
    pending_reservation: EventReservation,
    budget_busy: bool,
    data: Vec<String>,
    event_bytes: usize,
    skipping: bool,
    oversized_dropped: u64,
    bom_done: bool,
}

impl SseSplit {
    fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for part in chunk.chunks(65536) {
            events.extend(self.feed_part(part));
            if self.oversized_dropped != 0 || self.budget_busy {
                break;
            }
        }
        events
    }

    fn feed_part(&mut self, chunk: &[u8]) -> Vec<String> {
        let no_line_end = self.bom_done
            && !self.pending.ends_with(b"\r")
            && !chunk.iter().any(|b| matches!(b, b'\r' | b'\n'));
        if !self.pending_reservation.extend(&mut self.pending, chunk) {
            self.pending = Vec::new();
            self.pending_reservation.release();
            self.data.clear();
            self.budget_busy = true;
            self.skipping = true;
            return Vec::new();
        }
        if no_line_end {
            if self.pending.len() + self.event_bytes > MAX_PENDING_BYTES {
                self.pending.clear();
                self.data.clear();
                self.event_bytes = 0;
                self.oversized_dropped += 1;
                self.skipping = true;
            }
            return Vec::new();
        }
        if !strip_bom_start(&mut self.pending, &mut self.bom_done) {
            return Vec::new();
        }
        let mut events = Vec::new();
        let (lines, consumed) = split_lines(&self.pending);
        for (from, to, seg_end) in lines {
            let line = &self.pending[from..to];
            if self.skipping {
                if line.is_empty() {
                    self.skipping = false;
                }
                continue;
            }
            self.event_bytes += seg_end - from;
            if self.event_bytes > MAX_PENDING_BYTES {
                self.data.clear();
                self.event_bytes = 0;
                self.oversized_dropped += 1;
                self.skipping = true;
                break;
            }
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(std::mem::take(&mut self.data).join("\n"));
                }
                self.event_bytes = 0;
                continue;
            }
            if let Some(payload) = line.strip_prefix(b"data:") {
                let payload = if payload.first() == Some(&b' ') {
                    &payload[1..]
                } else {
                    payload
                };
                self.data
                    .push(String::from_utf8_lossy(payload).into_owned());
            }
        }
        self.pending.drain(..consumed);
        if self.pending.is_empty() && self.event_bytes == 0 {
            self.pending = Vec::new();
            self.pending_reservation.release();
        }
        if self.pending.len() + self.event_bytes > MAX_PENDING_BYTES {
            self.pending.clear();
            self.data.clear();
            self.event_bytes = 0;
            self.oversized_dropped += 1;
            self.skipping = true;
        }
        events
    }

    /// Oversized events dropped since the last call, for the translators'
    /// dropped-field counter.
    fn take_oversized_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.oversized_dropped)
    }

    fn finish(&mut self) -> Option<String> {
        let mut data = std::mem::take(&mut self.data);
        let residue = std::mem::take(&mut self.pending);
        self.event_bytes = 0;
        if self.skipping {
            self.skipping = false;
            return None;
        }
        let residue = residue.strip_suffix(b"\r").unwrap_or(&residue);
        let (lines, consumed) = split_lines(residue);
        let mut ranges: Vec<(usize, usize)> =
            lines.into_iter().map(|(from, to, _)| (from, to)).collect();
        if consumed < residue.len() {
            ranges.push((consumed, residue.len()));
        }
        for (from, to) in ranges {
            let line = String::from_utf8_lossy(&residue[from..to]);
            if line.is_empty() {
                continue;
            }
            if let Some(payload) = line.strip_prefix("data:") {
                data.push(payload.strip_prefix(' ').unwrap_or(payload).to_string());
            }
        }
        if data.is_empty() {
            None
        } else {
            let joined = data.join("\n");
            if joined.len() > MAX_PENDING_BYTES {
                self.oversized_dropped += 1;
                None
            } else {
                Some(joined)
            }
        }
    }
}

fn stream_id(prefix: &str) -> String {
    format!("{prefix}-wefton-{:016x}", rand::random::<u64>())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sse_data(payload: &str) -> Vec<u8> {
    format!("data: {payload}\n\n").into_bytes()
}

fn sse_event(event: &str, payload: &str) -> Vec<u8> {
    format!("event: {event}\ndata: {payload}\n\n").into_bytes()
}

pub(crate) fn limit_fault(api: ApiFormat, reason: &str) -> Vec<u8> {
    let mut body = client_fault(&ProviderFault::Unreadable { status: 502 }, api);
    body["error"]["message"] = Value::String(reason.to_owned());
    if api == ApiFormat::Openai {
        body["error"]["code"] = Value::String(reason.to_owned());
    }
    match api {
        ApiFormat::Openai => sse_data(&body.to_string()),
        ApiFormat::Anthropic => sse_event("error", &body.to_string()),
    }
}

/// A direct stream's allowlist gate: data lines pass through untouched,
/// but only when the one judging function ([`judge_frame`]) passes its data
/// for this route's API. Anything else ends the stream with our own fault
/// frame; a well-formed object of an unknown type without any error is
/// dropped and counted instead. Comments and empty events are dropped — the
/// only keep-alive on the wire is our own empty comment — and no event is
/// held back longer than its blank terminator, so a chunk boundary anywhere
/// loses nothing. Lines end at CR, LF, or CRLF; a BOM at the start is taken
/// off. An event past the shared event limit ends the stream with a fault.
pub struct DirectStreamGate {
    pending: Vec<u8>,
    pending_reservation: EventReservation,
    raw: Vec<u8>,
    data: Vec<String>,
    saw_comment: bool,
    saw_data: bool,
    unframed: bool,
    forwarded_cr: bool,
    saw_event: bool,
    event_bytes: usize,
    skipping: bool,
    finished: bool,
    saw_error: bool,
    local_busy: bool,
    dropped: u64,
    unknown_dropped: u64,
    bom_done: bool,
    shape: AnswerShape,
    client_api: ApiFormat,
    model: String,
}

impl DirectStreamGate {
    pub fn new(shape: AnswerShape, client_api: ApiFormat, model: &str) -> Self {
        Self {
            pending: Vec::new(),
            pending_reservation: EventReservation::shared(),
            raw: Vec::new(),
            data: Vec::new(),
            saw_comment: false,
            saw_data: false,
            unframed: false,
            forwarded_cr: false,
            saw_event: false,
            event_bytes: 0,
            skipping: false,
            finished: false,
            saw_error: false,
            local_busy: false,
            dropped: 0,
            unknown_dropped: 0,
            bom_done: false,
            shape,
            client_api,
            model: model.to_owned(),
        }
    }

    pub fn dropped_fields(&self) -> u64 {
        self.dropped
    }

    pub fn saw_error(&self) -> bool {
        self.saw_error
    }

    pub fn close_upstream(&self) -> bool {
        self.saw_error
    }

    fn clear_event(&mut self) {
        self.raw = Vec::new();
        self.data = Vec::new();
        self.saw_comment = false;
        self.saw_event = false;
        self.event_bytes = 0;
    }

    /// One line of the in-progress event: data lines are judged and kept,
    /// comment lines are dropped (they earn our own keep-alive instead),
    /// and the client event name can only come from a judged type.
    fn push_line(&mut self, line: &[u8], segment: &[u8]) {
        if line.first() == Some(&b':') {
            self.saw_comment = true;
            return;
        }
        if let Some(payload) = line.strip_prefix(b"data:") {
            self.saw_data = true;
            let payload = if payload.first() == Some(&b' ') {
                &payload[1..]
            } else {
                payload
            };
            self.data
                .push(String::from_utf8_lossy(payload).into_owned());
            self.raw.extend_from_slice(segment);
        } else if line.starts_with(b"event:") {
            self.saw_event = true;
        } else if !line.iter().all(u8::is_ascii_whitespace)
            && ![&b"id:"[..], b"retry:"]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        {
            self.unframed = true;
        }
    }

    /// Judge the in-progress event now that it is complete. Returns true
    /// when the stream ends here with our fault frame.
    fn complete_event(&mut self, out: &mut Vec<u8>) -> bool {
        if self.data.is_empty() {
            if self.saw_comment {
                // The provider's keep-alive, in our own bytes.
                out.extend_from_slice(b":\n\n");
            }
            self.clear_event();
            return false;
        }
        let payload = self.data.join("\n");
        if payload.trim().is_empty() {
            // An empty frame: dropped silently.
            self.clear_event();
            return false;
        }
        match judge_frame(self.shape, &payload) {
            (FrameVerdict::Pass, value) => {
                // Only these two shapes restrict type to a list of event
                // names. Never copy an arbitrary JSON string into a header.
                let name = value.as_ref().and_then(|v| v["type"].as_str());
                if let (true, AnswerShape::Anthropic | AnswerShape::Responses, Some(name)) =
                    (self.saw_event, self.shape, name)
                {
                    out.extend_from_slice(b"event: ");
                    out.extend_from_slice(name.as_bytes());
                    out.push(b'\n');
                }
                out.extend_from_slice(&std::mem::take(&mut self.raw));
            }
            (FrameVerdict::Drop, _) => {
                self.dropped += 1;
                self.unknown_dropped += 1;
            }
            (FrameVerdict::Fault, _) => {
                self.log_unknown_dropped();
                let fault = ProviderFault::of_frame(&payload, &self.model);
                out.extend_from_slice(&self.fault_frame(&fault));
                self.saw_error = true;
                self.finished = true;
                self.pending.clear();
                return true;
            }
        }
        self.clear_event();
        false
    }

    /// The dropped unknown events, one line in the log with the number only:
    /// never a byte of the events themselves.
    fn log_unknown_dropped(&self) {
        if self.unknown_dropped > 0 {
            tracing::info!(unknown_stream_events_dropped = self.unknown_dropped);
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in chunk.chunks(65536) {
            out.extend(self.feed_part(part));
            if self.finished {
                break;
            }
        }
        out
    }

    pub(crate) fn local_busy(&self) -> bool {
        self.local_busy
    }

    fn buffer_fault(&mut self, reason: &str) -> Vec<u8> {
        self.local_busy = reason == "gateway_busy";
        self.pending = Vec::new();
        self.pending_reservation.release();
        self.clear_event();
        self.finished = true;
        self.saw_error = true;
        limit_fault(self.client_api, reason)
    }

    fn too_large(&mut self) -> Vec<u8> {
        self.buffer_fault("event_too_large")
    }

    fn feed_part(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let no_line_end = self.bom_done
            && !self.pending.ends_with(b"\r")
            && !chunk.iter().any(|b| matches!(b, b'\r' | b'\n'));
        if !self.pending_reservation.extend(&mut self.pending, chunk) {
            return self.buffer_fault("gateway_busy");
        }
        if no_line_end {
            return if self.pending.len() + self.event_bytes > MAX_PENDING_BYTES {
                self.too_large()
            } else {
                Vec::new()
            };
        }
        if !strip_bom_start(&mut self.pending, &mut self.bom_done) {
            return Vec::new();
        }
        let mut out = Vec::new();
        // Preserve the LF of a split CRLF only when we actually sent the
        // preceding blank CR. The splitter consumes it as an empty event.
        if std::mem::take(&mut self.forwarded_cr) && self.pending.starts_with(b"\n") {
            out.push(b'\n');
        }
        let (lines, consumed) = split_lines(&self.pending);
        for (from, to, seg_end) in lines {
            let line = self.pending[from..to].to_vec();
            let segment = self.pending[from..seg_end].to_vec();
            if self.skipping {
                if line.is_empty() {
                    self.skipping = false;
                }
                continue;
            }
            self.event_bytes += seg_end - from;
            if self.event_bytes > MAX_PENDING_BYTES {
                out.extend(self.too_large());
                return out;
            }
            if line.is_empty() {
                // Removing an intervening field can turn two line endings
                // into one CRLF, losing the event boundary.
                if self.raw.ends_with(b"\r") && segment == b"\n" {
                    self.raw.push(b'\n');
                }
                self.raw.extend_from_slice(&segment);
                let before = out.len();
                if self.complete_event(&mut out) {
                    return out;
                }
                self.forwarded_cr =
                    seg_end == self.pending.len() && out.len() > before && out.ends_with(b"\r");
                continue;
            }
            self.push_line(&line, &segment);
        }
        self.pending.drain(..consumed);
        if self.pending.is_empty() && self.event_bytes == 0 {
            self.pending = Vec::new();
            self.pending_reservation.release();
        }
        if self.pending.len() + self.event_bytes > MAX_PENDING_BYTES {
            out.extend(self.too_large());
        }
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        if self.skipping {
            // The tail belongs to a dropped oversized event: never forward it.
            return Vec::new();
        }
        // One partial line at most: feed consumed every complete line. A
        // trailing held-back CR is a lone line ending at end of stream.
        let residue = std::mem::take(&mut self.pending);
        let line = residue.strip_suffix(b"\r").unwrap_or(&residue);
        if line.is_empty() {
            self.raw.extend_from_slice(&residue);
        } else {
            self.event_bytes += residue.len();
            if self.event_bytes > MAX_PENDING_BYTES {
                return self.too_large();
            }
            self.push_line(line, &residue);
        }
        let mut out = Vec::new();
        self.complete_event(&mut out);
        if self.unframed && !self.saw_data {
            self.saw_error = true;
            let fault = ProviderFault::of_frame("", &self.model);
            out.extend(self.fault_frame(&fault));
        }
        self.pending_reservation.release();
        self.log_unknown_dropped();
        out
    }

    fn fault_frame(&self, fault: &ProviderFault) -> Vec<u8> {
        let body = client_fault(fault, self.client_api).to_string();
        match self.client_api {
            ApiFormat::Openai => sse_data(&body),
            ApiFormat::Anthropic => sse_event("error", &body),
        }
    }
}

/// Translate an Anthropic SSE stream to OpenAI chat-completion chunks.
pub struct AnthropicToOpenAiStream {
    requested_model: String,
    split: SseSplit,
    started: bool,
    finished: bool,
    id: String,
    model: String,
    created: u64,
    input_tokens: u64,
    output_tokens: u64,
    stop_reason: Option<String>,
    tool_index: HashMap<u32, u32>,
    next_tool: u32,
    include_usage: bool,
    dropped: u64,
    unknown_dropped: u64,
    saw_error: bool,
}

impl AnthropicToOpenAiStream {
    /// `include_usage` mirrors the client's `stream_options.include_usage`:
    /// only then is a trailing usage chunk emitted.
    pub fn new(include_usage: bool) -> Self {
        Self::with_created(include_usage, now_secs())
    }

    /// Test-injectable clock: production passes `now_secs()` via [`Self::new`];
    /// tests pass one fixed value so every stream in a split test agrees.
    fn with_created(include_usage: bool, created: u64) -> Self {
        Self {
            requested_model: String::new(),
            split: SseSplit::default(),
            started: false,
            finished: false,
            id: stream_id("chatcmpl"),
            model: String::new(),
            created,
            input_tokens: 0,
            output_tokens: 0,
            stop_reason: None,
            tool_index: HashMap::new(),
            next_tool: 0,
            include_usage,
            dropped: 0,
            unknown_dropped: 0,
            saw_error: false,
        }
    }

    /// Set the selected upstream model for classifying an error frame.
    pub fn with_requested_model(mut self, model: &str) -> Self {
        self.requested_model = model.to_owned();
        self
    }

    pub fn dropped_fields(&self) -> u64 {
        self.dropped
    }

    pub fn saw_error(&self) -> bool {
        self.saw_error
    }

    pub(crate) fn local_busy(&self) -> bool {
        self.split.budget_busy
    }

    pub fn close_upstream(&self) -> bool {
        self.saw_error
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for event in self.split.feed(chunk) {
            out.extend_from_slice(&self.feed_event(&event));
            if self.finished {
                break;
            }
        }
        let reason = if self.split.budget_busy {
            Some("gateway_busy")
        } else if self.split.take_oversized_dropped() != 0 {
            Some("event_too_large")
        } else {
            None
        };
        if let Some(reason) = reason.filter(|_| !self.finished) {
            out.extend(limit_fault(ApiFormat::Openai, reason));
            self.saw_error = true;
            self.finished = true;
        }
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(event) = self.split.finish() {
            out.extend_from_slice(&self.feed_event(&event));
        }
        self.dropped += self.split.take_oversized_dropped();
        if !self.finished {
            // The upstream ended without message_stop: signal an error,
            // never synthesize a successful completion.
            self.ensure_started(&mut out);
            let payload = serde_json::json!({
                "error": {
                    "message": "upstream stream ended before message_stop",
                    "type": "api_error",
                },
            });
            out.extend_from_slice(&sse_data(&payload.to_string()));
            out.extend_from_slice(b"data: [DONE]\n\n");
            self.saw_error = true;
            self.finished = true;
        }
        if self.unknown_dropped > 0 {
            tracing::info!(unknown_stream_events_dropped = self.unknown_dropped);
        }
        out
    }

    fn feed_event(&mut self, event: &str) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let trimmed = event.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return Vec::new();
        }
        let mut out = Vec::new();
        // The one judging function, on the upstream shape: only an answer
        // frame reaches translation; anything else ends the stream with
        // our fault frame, and an unknown frame without an error is
        // dropped and counted.
        let parsed = match judge_frame(AnswerShape::Anthropic, trimmed) {
            (FrameVerdict::Pass, Some(parsed)) => parsed,
            (FrameVerdict::Pass, None) => return Vec::new(),
            (FrameVerdict::Drop, _) => {
                self.dropped += 1;
                self.unknown_dropped += 1;
                return Vec::new();
            }
            (FrameVerdict::Fault, _) => {
                self.ensure_started(&mut out);
                let fault = ProviderFault::of_frame(event, &self.requested_model);
                out.extend_from_slice(&sse_data(&fault.openai().to_string()));
                out.extend_from_slice(b"data: [DONE]\n\n");
                self.saw_error = true;
                self.finished = true;
                return out;
            }
        };
        match parsed.get("type").and_then(|t| t.as_str()) {
            Some("message_start") => {
                if self.started {
                    self.dropped += 1;
                    return out;
                }
                if let Some(message) = parsed.get("message") {
                    if let Some(id) = message.get("id").and_then(|v| v.as_str()) {
                        self.id = id.to_string();
                    }
                    if let Some(model) = message.get("model").and_then(|v| v.as_str()) {
                        self.model = model.to_string();
                    }
                    self.input_tokens = message
                        .get("usage")
                        .and_then(|u| u.get("input_tokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                }
                self.ensure_started(&mut out);
            }
            Some("content_block_start") => {
                self.ensure_started(&mut out);
                let index = parsed.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let block = parsed.get("content_block");
                let block_type = block.and_then(|b| b.get("type")).and_then(|t| t.as_str());
                if block_type == Some("tool_use") {
                    let assigned = *self.tool_index.entry(index).or_insert_with(|| {
                        let assigned = self.next_tool;
                        self.next_tool += 1;
                        assigned
                    });
                    let id = block
                        .and_then(|b| b.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let name = block
                        .and_then(|b| b.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    self.emit_tool_delta(&mut out, assigned, Some(id), Some(name), Some(""));
                } else if block_type != Some("text") {
                    self.dropped += 1;
                }
            }
            Some("content_block_delta") => {
                self.ensure_started(&mut out);
                let index = parsed.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let delta = parsed.get("delta");
                // Members outside the served delta schema count, like the
                // non-streaming converter counts unknown fields.
                // Unrecognized delta types keep their single whole-delta
                // count below instead of counting per member.
                let known: Option<&[&str]> =
                    match delta.and_then(|d| d.get("type")).and_then(|t| t.as_str()) {
                        Some("text_delta") => Some(&["type", "text"]),
                        Some("input_json_delta") => Some(&["type", "partial_json"]),
                        _ => None,
                    };
                if let (Some(obj), Some(known)) = (delta.and_then(|d| d.as_object()), known) {
                    for (key, _) in obj.iter() {
                        if !known.contains(&key.as_str()) {
                            self.dropped += 1;
                        }
                    }
                }
                match delta.and_then(|d| d.get("type")).and_then(|t| t.as_str()) {
                    Some("text_delta") => {
                        if let Some(text) =
                            delta.and_then(|d| d.get("text")).and_then(|t| t.as_str())
                        {
                            let payload = serde_json::json!({
                                "id": self.id,
                                "object": "chat.completion.chunk",
                                "created": self.created,
                                "model": self.model,
                                "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": Value::Null}],
                            });
                            out.extend_from_slice(&sse_data(&payload.to_string()));
                        } else {
                            self.dropped += 1;
                        }
                    }
                    Some("input_json_delta") => {
                        let fragment = delta
                            .and_then(|d| d.get("partial_json"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        match self.tool_index.get(&index).copied() {
                            Some(tool) => {
                                self.emit_tool_delta(&mut out, tool, None, None, Some(fragment))
                            }
                            None => self.dropped += 1,
                        }
                    }
                    _ => self.dropped += 1,
                }
            }
            Some("content_block_stop") | Some("ping") => {}
            Some("message_delta") => {
                if let Some(reason) = parsed
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(|v| v.as_str())
                {
                    self.stop_reason = Some(reason.to_string());
                }
                if let Some(output) = parsed
                    .get("usage")
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(|v| v.as_u64())
                {
                    self.output_tokens = output;
                }
            }
            Some("message_stop") => {
                self.ensure_started(&mut out);
                self.emit_finish(&mut out);
            }
            // Error frames never reach translation: the judge turns them
            // into our fault frame above. Unknown frames are dropped
            // there too; what remains here is defensive.
            _ => self.dropped += 1,
        }
        out
    }

    fn ensure_started(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        let payload = serde_json::json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": Value::Null}],
        });
        out.extend_from_slice(&sse_data(&payload.to_string()));
    }

    fn emit_tool_delta(
        &self,
        out: &mut Vec<u8>,
        index: u32,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) {
        let mut function = serde_json::Map::new();
        if let Some(name) = name {
            function.insert("name".into(), Value::String(name.to_string()));
        }
        if let Some(arguments) = arguments {
            function.insert("arguments".into(), Value::String(arguments.to_string()));
        }
        let mut call =
            serde_json::json!({"index": index, "type": "function", "function": function});
        if let Some(id) = id {
            call["id"] = Value::String(id.to_string());
        }
        let payload = serde_json::json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index": 0, "delta": {"tool_calls": [call]}, "finish_reason": Value::Null}],
        });
        out.extend_from_slice(&sse_data(&payload.to_string()));
    }

    fn emit_finish(&mut self, out: &mut Vec<u8>) {
        if self.finished {
            return;
        }
        self.finished = true;
        let finish = openai_finish_reason(self.stop_reason.as_deref());
        let payload = serde_json::json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
        });
        out.extend_from_slice(&sse_data(&payload.to_string()));
        if self.include_usage {
            let usage = serde_json::json!({
                "id": self.id,
                "object": "chat.completion.chunk",
                "created": self.created,
                "model": self.model,
                "choices": [],
                "usage": {
                    "prompt_tokens": self.input_tokens,
                    "completion_tokens": self.output_tokens,
                    "total_tokens": self.input_tokens + self.output_tokens,
                },
            });
            out.extend_from_slice(&sse_data(&usage.to_string()));
        }
        out.extend_from_slice(b"data: [DONE]\n\n");
    }
}

/// Translate an OpenAI chat-completion SSE stream to Anthropic events.
pub struct OpenAiToAnthropicStream {
    requested_model: String,
    split: SseSplit,
    started: bool,
    finished: bool,
    id: String,
    model: String,
    text_block: Option<u32>,
    tool_block: HashMap<u32, u32>,
    next_block: u32,
    input_tokens: u64,
    output_tokens: u64,
    saw_usage: bool,
    stop_reason: Option<String>,
    dropped: u64,
    unknown_dropped: u64,
    saw_error: bool,
}

impl OpenAiToAnthropicStream {
    pub fn new() -> Self {
        Self::with_id(stream_id("msg"))
    }

    /// Test-injectable id: production passes a random id via [`Self::new`];
    /// tests pass one fixed value so every stream in a split test agrees.
    fn with_id(id: String) -> Self {
        Self {
            requested_model: String::new(),
            split: SseSplit::default(),
            started: false,
            finished: false,
            id,
            model: String::new(),
            text_block: None,
            tool_block: HashMap::new(),
            next_block: 0,
            input_tokens: 0,
            output_tokens: 0,
            saw_usage: false,
            stop_reason: None,
            dropped: 0,
            unknown_dropped: 0,
            saw_error: false,
        }
    }

    /// Set the selected upstream model for classifying an error frame.
    pub fn with_requested_model(mut self, model: &str) -> Self {
        self.requested_model = model.to_owned();
        self
    }

    pub fn dropped_fields(&self) -> u64 {
        self.dropped
    }

    pub fn saw_error(&self) -> bool {
        self.saw_error
    }

    pub(crate) fn local_busy(&self) -> bool {
        self.split.budget_busy
    }

    pub fn close_upstream(&self) -> bool {
        self.saw_error
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for event in self.split.feed(chunk) {
            out.extend_from_slice(&self.feed_event(&event));
            if self.finished {
                break;
            }
        }
        let reason = if self.split.budget_busy {
            Some("gateway_busy")
        } else if self.split.take_oversized_dropped() != 0 {
            Some("event_too_large")
        } else {
            None
        };
        if let Some(reason) = reason.filter(|_| !self.finished) {
            out.extend(limit_fault(ApiFormat::Anthropic, reason));
            self.saw_error = true;
            self.finished = true;
        }
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(event) = self.split.finish() {
            out.extend_from_slice(&self.feed_event(&event));
        }
        self.dropped += self.split.take_oversized_dropped();
        if !self.finished {
            // The upstream ended without [DONE]: signal an error, never
            // synthesize a successful completion.
            self.ensure_started(&mut out);
            let payload = serde_json::json!({
                "type": "error",
                "error": {
                    "type": "api_error",
                    "message": "upstream stream ended before [DONE]",
                },
            });
            out.extend_from_slice(&sse_event("error", &payload.to_string()));
            self.saw_error = true;
            self.finished = true;
        }
        if self.unknown_dropped > 0 {
            tracing::info!(unknown_stream_events_dropped = self.unknown_dropped);
        }
        out
    }

    fn feed_event(&mut self, event: &str) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let trimmed = event.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        if trimmed == "[DONE]" {
            let mut out = Vec::new();
            self.ensure_started(&mut out);
            self.emit_stop(&mut out);
            return out;
        }
        let mut out = Vec::new();
        // The one judging function, on the upstream shape: only an answer
        // frame reaches translation; anything else ends the stream with
        // our fault frame, and an unknown frame without an error is
        // dropped and counted. A null `error` beside `choices` passes: it
        // is an ordinary chunk, not an error.
        let parsed = match judge_frame(AnswerShape::Chat, trimmed) {
            (FrameVerdict::Pass, Some(parsed)) => parsed,
            (FrameVerdict::Pass, None) => return Vec::new(),
            (FrameVerdict::Drop, _) => {
                self.dropped += 1;
                self.unknown_dropped += 1;
                return Vec::new();
            }
            (FrameVerdict::Fault, _) => {
                self.ensure_started(&mut out);
                let fault = ProviderFault::of_frame(event, &self.requested_model);
                let body = client_fault(&fault, ApiFormat::Anthropic);
                out.extend_from_slice(&sse_event("error", &body.to_string()));
                self.saw_error = true;
                self.finished = true;
                return out;
            }
        };
        if let Some(id) = parsed.get("id").and_then(|v| v.as_str()) {
            if !self.started {
                self.id = id.to_string();
            }
        }
        if let Some(model) = parsed.get("model").and_then(|v| v.as_str()) {
            if !self.started {
                self.model = model.to_string();
            }
        }
        if let Some(usage) = parsed.get("usage") {
            self.record_usage(usage);
        }
        let choices = parsed.get("choices").and_then(|c| c.as_array());
        match choices {
            Some(choices) if !choices.is_empty() => {
                self.ensure_started(&mut out);
                let choice = &choices[0];
                if choices.len() > 1 {
                    self.dropped += choices.len() as u64 - 1;
                }
                if let Some(delta) = choice.get("delta") {
                    self.feed_delta(delta, &mut out);
                }
                if let Some(reason) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                    self.stop_reason = Some(anthropic_stop_reason(Some(reason)).to_string());
                }
            }
            _ => {
                if parsed.get("usage").is_none() {
                    self.dropped += 1;
                } else {
                    self.ensure_started(&mut out);
                }
            }
        }
        out
    }

    fn record_usage(&mut self, usage: &Value) {
        if let Some(prompt) = usage.get("prompt_tokens").and_then(|v| v.as_u64()) {
            self.input_tokens = prompt;
            self.saw_usage = true;
        }
        if let Some(completion) = usage.get("completion_tokens").and_then(|v| v.as_u64()) {
            self.output_tokens = completion;
            self.saw_usage = true;
        }
    }

    fn feed_delta(&mut self, delta: &Value, out: &mut Vec<u8>) {
        // Unrecognized delta members are skipped and counted exactly like
        // the non-streaming converter counts unknown fields. The
        // listed keys are the delta schema this translator serves; `role`
        // is consumed structurally (the translator emits its own role).
        if let Some(obj) = delta.as_object() {
            for (key, _) in obj.iter() {
                if !matches!(
                    key.as_str(),
                    "content" | "tool_calls" | "refusal" | "reasoning_content" | "audio" | "role"
                ) {
                    self.dropped += 1;
                }
            }
        }
        if let Some(content) = delta.get("content").and_then(|v| v.as_str()) {
            if !content.is_empty() {
                let index = self.ensure_text_block(out);
                let payload = serde_json::json!({
                    "type": "content_block_delta",
                    "index": index,
                    "delta": {"type": "text_delta", "text": content},
                });
                out.extend_from_slice(&sse_event("content_block_delta", &payload.to_string()));
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for call in calls {
                // Tool metadata outside the served schema counts.
                if let Some(obj) = call.as_object() {
                    for (key, _) in obj.iter() {
                        if !matches!(key.as_str(), "index" | "id" | "type" | "function") {
                            self.dropped += 1;
                        }
                    }
                    if let Some(function) = obj.get("function").and_then(|f| f.as_object()) {
                        for (key, _) in function.iter() {
                            if !matches!(key.as_str(), "name" | "arguments") {
                                self.dropped += 1;
                            }
                        }
                    }
                }
                let Some(index) = call.get("index").and_then(|v| v.as_u64()).map(|v| v as u32)
                else {
                    self.dropped += 1;
                    continue;
                };
                let block = match self.tool_block.get(&index).copied() {
                    Some(block) => block,
                    None => {
                        let block = self.next_block;
                        self.next_block += 1;
                        self.tool_block.insert(index, block);
                        let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let name = call
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let payload = serde_json::json!({
                            "type": "content_block_start",
                            "index": block,
                            "content_block": {"type": "tool_use", "id": id, "name": name},
                        });
                        out.extend_from_slice(&sse_event(
                            "content_block_start",
                            &payload.to_string(),
                        ));
                        block
                    }
                };
                let fragment = call
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !fragment.is_empty() {
                    let payload = serde_json::json!({
                        "type": "content_block_delta",
                        "index": block,
                        "delta": {"type": "input_json_delta", "partial_json": fragment},
                    });
                    out.extend_from_slice(&sse_event("content_block_delta", &payload.to_string()));
                }
            }
        }
        for key in ["refusal", "reasoning_content", "audio"] {
            if delta.get(key).is_some() {
                self.dropped += 1;
            }
        }
    }

    fn ensure_text_block(&mut self, out: &mut Vec<u8>) -> u32 {
        if let Some(index) = self.text_block {
            return index;
        }
        let index = self.next_block;
        self.next_block += 1;
        self.text_block = Some(index);
        let payload = serde_json::json!({
            "type": "content_block_start",
            "index": index,
            "content_block": {"type": "text", "text": ""},
        });
        out.extend_from_slice(&sse_event("content_block_start", &payload.to_string()));
        index
    }

    fn ensure_started(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        // Input usage is unknown until the trailing usage chunk; zeros are
        // the documented placeholder, corrected by message_delta.
        let payload = serde_json::json!({
            "type": "message_start",
            "message": {
                "id": self.id,
                "type": "message",
                "role": "assistant",
                "model": self.model,
                "content": [],
                "usage": {"input_tokens": self.input_tokens, "output_tokens": 0},
            },
        });
        out.extend_from_slice(&sse_event("message_start", &payload.to_string()));
    }

    fn emit_stop(&mut self, out: &mut Vec<u8>) {
        if self.finished {
            return;
        }
        self.finished = true;
        // One stop per opened block, in index order, before the message
        // ends (Anthropic streaming protocol).
        for index in 0..self.next_block {
            let payload = serde_json::json!({
                "type": "content_block_stop",
                "index": index,
            });
            out.extend_from_slice(&sse_event("content_block_stop", &payload.to_string()));
        }
        let stop = self
            .stop_reason
            .clone()
            .unwrap_or_else(|| "end_turn".to_string());
        let mut delta = serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": stop},
        });
        if self.saw_usage {
            delta["usage"] = serde_json::json!({
                "input_tokens": self.input_tokens,
                "output_tokens": self.output_tokens,
            });
        }
        out.extend_from_slice(&sse_event("message_delta", &delta.to_string()));
        let payload = serde_json::json!({"type": "message_stop"});
        out.extend_from_slice(&sse_event("message_stop", &payload.to_string()));
    }
}

impl Default for OpenAiToAnthropicStream {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn chat_usage_without_choices_is_stream_only_and_plain_errors_fault() {
        let payload = r#"{"usage":{"prompt_tokens":7,"completion_tokens":4}}"#;
        let wire = format!("data: {payload}\n\ndata: [DONE]\n\n");
        let mut direct = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        assert_eq!(direct.feed(wire.as_bytes()), wire.as_bytes());
        assert!(!is_answer_body(
            AnswerShape::Chat,
            &serde_json::from_str(payload).unwrap()
        ));
        let mut translated = OpenAiToAnthropicStream::new();
        let frames = parse_data_frames(&translated.feed(wire.as_bytes()));
        assert!(frames
            .iter()
            .any(|frame| frame["usage"]["output_tokens"] == 4));
        for body in ["provider details", "upstream error: provider details\n\n"] {
            let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
            assert!(gate.feed(body.as_bytes()).is_empty());
            let fault = String::from_utf8(gate.finish()).unwrap();
            assert!(
                gate.saw_error() && fault.contains("error") && !fault.contains("provider details")
            );
        }
    }

    #[test]
    fn blank_cr_dispatches_without_waiting_for_more_bytes() {
        let wire = b"data: [DONE]\r\r";
        for cut in 0..=wire.len() {
            let mut direct = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
            let mut out = direct.feed(&wire[..cut]);
            out.extend(direct.feed(&wire[cut..]));
            assert_eq!(out, wire);
            assert_eq!(direct.feed(b"\n"), b"\n");
            let mut split = super::SseSplit::default();
            let mut events = split.feed(&wire[..cut]);
            events.extend(split.feed(&wire[cut..]));
            assert_eq!(events, ["[DONE]"]);
            assert!(split.feed(b"\n").is_empty());
        }
    }

    #[test]
    fn routebig_sse_final_cr_ends_line() {
        let mut split = super::SseSplit::default();
        assert!(split.feed(b"data: hello\r").is_empty());
        assert_eq!(split.finish().as_deref(), Some("hello"));
    }
    #[test]
    fn routebig_responses_large_event_passes() {
        let event = format!(
            "data: {{\"type\":\"response.completed\",\"response\":{{\"text\":\"{}\"}}}}\n\n",
            "x".repeat(2 * 1024 * 1024)
        );
        let mut gate = super::DirectStreamGate::new(
            super::AnswerShape::Responses,
            crate::config::ApiFormat::Openai,
            "m",
        );
        let mut out = Vec::new();
        for chunk in event.as_bytes().chunks(8192) {
            out.extend(gate.feed(chunk));
        }
        out.extend(gate.finish());
        assert!(
            out == event.as_bytes(),
            "large response event was not forwarded whole"
        );
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn routebig_provider_error_choice_is_bounded_and_faults_both_clients() {
        let words = format!("provider says: {}", "é".repeat(3000));
        let event = format!(
            "data: {}\n\n",
            json!({"choices": [{"error": {"message": words}}]})
        );
        let mut direct = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let out = direct.feed(event.as_bytes());
        let frame: Value = serde_json::from_slice(
            out.strip_prefix(b"data: ")
                .unwrap()
                .strip_suffix(b"\n\n")
                .unwrap(),
        )
        .unwrap();
        let message = frame["error"]["message"].as_str().unwrap();
        assert!(message.starts_with("the provider"), "{message:?}");
        assert!(!message.contains("provider says"), "{message:?}");
        assert!(direct.saw_error());

        let mut translated = OpenAiToAnthropicStream::new();
        let out = translated.feed(event.as_bytes());
        let frames = parse_data_frames(&out);
        let message = frames
            .iter()
            .find_map(|f| f["error"]["message"].as_str())
            .unwrap();
        assert!(message.starts_with("the provider"), "{message:?}");
        assert!(!message.contains("provider says"), "{message:?}");
        assert!(translated.saw_error());
        assert_eq!(
            judge_frame(AnswerShape::Chat, r#"{"choices":[{"error":null}]}"#).0,
            FrameVerdict::Pass
        );
    }

    /// Feed bytes in odd-sized pieces to prove split events survive chunk
    /// boundaries, then finish; return the parsed `data:` payloads.
    fn run_feed(payloads: &[String], feed: &mut dyn FnMut(&[u8]) -> Vec<u8>) -> Vec<Value> {
        let wire = payloads.join("");
        let mut out = Vec::new();
        let mut at = 0;
        for size in [1usize, 2, 3, 5, 8, 13] {
            if at >= wire.len() {
                break;
            }
            let end = (at + size).min(wire.len());
            out.extend_from_slice(&feed(&wire.as_bytes()[at..end]));
            at = end;
        }
        if at < wire.len() {
            out.extend_from_slice(&feed(&wire.as_bytes()[at..]));
        }
        parse_data_frames(&out)
    }

    fn parse_data_frames(wire: &[u8]) -> Vec<Value> {
        let text = String::from_utf8_lossy(wire).into_owned();
        let mut frames = Vec::new();
        for line in text.lines() {
            if let Some(payload) = line.strip_prefix("data:") {
                let payload = payload.strip_prefix(' ').unwrap_or(payload);
                if payload == "[DONE]" {
                    frames.push(Value::String("[DONE]".into()));
                } else {
                    frames.push(serde_json::from_str(payload).unwrap());
                }
            }
        }
        frames
    }

    fn anthropic_event(event: &str, payload: &Value) -> String {
        format!("event: {event}\ndata: {}\n\n", payload)
    }

    fn openai_chunk(payload: &Value) -> String {
        format!("data: {}\n\n", payload)
    }

    #[test]
    fn test_judge_passes_only_answer_forms() {
        use AnswerShape::*;
        let chat = |payload: &str| judge_frame(Chat, payload).0;
        // Chat: `choices` is a list (empty only with `usage`), `error`
        // missing or null — and `[DONE]`.
        assert_eq!(
            chat(r#"{"choices":[{"delta":{"content":"hi"}}]}"#),
            FrameVerdict::Pass
        );
        assert_eq!(
            chat(r#"{"choices":[],"usage":{"prompt_tokens":1}}"#),
            FrameVerdict::Pass
        );
        assert_eq!(
            chat(r#"{"choices":[{"delta":{}}],"error":null}"#),
            FrameVerdict::Pass
        );
        assert_eq!(
            chat(r#"{"choices":[{"delta":{},"error":null}]}"#),
            FrameVerdict::Pass
        );
        assert_eq!(chat("[DONE]"), FrameVerdict::Pass);
        assert_eq!(chat("  [DONE]  "), FrameVerdict::Pass);
        // Well-formed objects without any error: dropped, counted.
        assert_eq!(chat(r#"{"choices":[]}"#), FrameVerdict::Drop);
        assert_eq!(chat(r#"{"id":"c"}"#), FrameVerdict::Drop);
        assert_eq!(chat(r#"{"type":"ping"}"#), FrameVerdict::Drop);
        // Everything else faults: an error in it, no object, no JSON.
        for payload in [
            r#"{"error":{"message":"boom"}}"#,
            r#"{"choices":[],"error":{"message":"boom"}}"#,
            r#"{"choices":[{"delta":{}}],"error":"boom"}"#,
            r#"{"choices":[{"error":{"message":"boom"}}]}"#,
            r#"{"type":"error"}"#,
            r#"{"object":"error","message":"boom"}"#,
            r#"[{"error":{"message":"boom"}}]"#,
            r#"42"#,
            r#""str""#,
            "upstream error: boom",
            r#"{"error":{"message":"cut"#,
            r#"{"error":{"message":"bad \q escape"}}"#,
            "data: {\"choices\":[]}",
            "[done]",
        ] {
            assert_eq!(chat(payload), FrameVerdict::Fault, "{payload}");
        }

        // Responses: `type` in the closed answer-event list.
        let responses = |payload: &str| judge_frame(Responses, payload).0;
        for name in RESPONSES_ANSWER_EVENTS {
            let payload = format!(r#"{{"type":"{name}","response":{{"id":"x"}}}}"#);
            assert_eq!(responses(&payload), FrameVerdict::Pass, "{name}");
        }
        assert_eq!(responses("[DONE]"), FrameVerdict::Pass);
        assert_eq!(
            responses(r#"{"type":"response.failed","response":{"id":"x"}}"#),
            FrameVerdict::Fault
        );
        assert_eq!(
            responses(r#"{"type":"response.failed","response":{"id":"x","error":null}}"#),
            FrameVerdict::Fault
        );
        assert_eq!(
            responses(
                r#"{"type":"response.incomplete","response":{"id":"x","error":{"code":"x"}}}"#
            ),
            FrameVerdict::Fault
        );
        assert_eq!(
            responses(r#"{"type":"response.incomplete","response":{"id":"x","error":null}}"#),
            FrameVerdict::Pass
        );
        assert_eq!(
            responses(
                r#"{"type":"response.completed","response":{"id":"x","error":{"code":"x"}}}"#
            ),
            FrameVerdict::Fault
        );
        assert_eq!(
            responses(r#"{"type":"response.future","response":{"id":"x"}}"#),
            FrameVerdict::Drop
        );
        assert_eq!(
            responses(r#"{"error":{"message":"boom"}}"#),
            FrameVerdict::Fault
        );
        assert_eq!(responses("plain words"), FrameVerdict::Fault);

        // Anthropic: the message events.
        let anthropic = |payload: &str| judge_frame(Anthropic, payload).0;
        for name in ANTHROPIC_STREAM_EVENTS {
            let payload = format!(r#"{{"type":"{name}"}}"#);
            assert_eq!(anthropic(&payload), FrameVerdict::Pass, "{name}");
        }
        assert_eq!(
            anthropic(r#"{"type":"error","error":{"type":"api_error"}}"#),
            FrameVerdict::Fault
        );
        assert_eq!(
            anthropic(r#"{"type":"message_start","error":{"a":1}}"#),
            FrameVerdict::Fault
        );
        assert_eq!(anthropic(r#"{"type":"future_event"}"#), FrameVerdict::Drop);
        assert_eq!(
            anthropic(r#"{"choices":[{"delta":{}}]}"#),
            FrameVerdict::Drop
        );
        assert_eq!(anthropic("plain words"), FrameVerdict::Fault);

        // Other endpoints: any object without an error.
        let other = |payload: &str| judge_frame(Other, payload).0;
        assert_eq!(other(r#"{"id":"x"}"#), FrameVerdict::Pass);
        assert_eq!(other(r#"{}"#), FrameVerdict::Pass);
        assert_eq!(
            other(r#"{"error":{"message":"boom"}}"#),
            FrameVerdict::Fault
        );
        assert_eq!(other("[1,2]"), FrameVerdict::Fault);
        assert_eq!(other("plain words"), FrameVerdict::Fault);
    }

    #[test]
    fn test_is_answer_body_by_route() {
        use AnswerShape::*;
        // Chat answers carry `choices`.
        assert!(is_answer_body(
            Chat,
            &json!({"choices":[{"message":{"content":"hi"}}]})
        ));
        assert!(!is_answer_body(Chat, &json!({"content":[]})));
        assert!(!is_answer_body(
            Chat,
            &json!({"choices":[],"error":{"message":"x"}})
        ));
        // Anthropic answers are `type message`.
        assert!(is_answer_body(
            Anthropic,
            &json!({"type":"message","content":[]})
        ));
        assert!(!is_answer_body(
            Anthropic,
            &json!({"type":"message_start","message":{}})
        ));
        assert!(!is_answer_body(
            Anthropic,
            &json!({"type":"error","error":{"type":"api_error"}})
        ));
        // Responses answers are response objects.
        assert!(is_answer_body(
            Responses,
            &json!({"object":"response","status":"completed","output":[]})
        ));
        assert!(is_answer_body(Responses, &json!({"status":"incomplete"})));
        assert!(is_answer_body(Responses, &json!({"output":[]})));
        assert!(!is_answer_body(
            Responses,
            &json!({"object":"response","status":"failed","error":{"code":"x"}})
        ));
        assert!(!is_answer_body(
            Responses,
            &json!({"choices":[{"message":{}}]})
        ));
        // Anything else is any object without an error.
        assert!(is_answer_body(Other, &json!({"id":"x"})));
        assert!(is_answer_body(Other, &json!({})));
        assert!(!is_answer_body(Other, &json!([{"id":"x"}])));
        assert!(!is_answer_body(Other, &json!("text")));
    }

    #[test]
    fn blank_cr_delivers_without_another_byte_and_split_crlf_stays_exact() {
        let wire = b"data: {\"choices\":[{}]}\r\r";
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        assert_eq!(gate.feed(wire), wire);
        assert_eq!(gate.feed(b"\ndata: [DONE]\r\n\r"), b"\ndata: [DONE]\r\n\r");
        assert_eq!(gate.feed(b"\n"), b"\n");
        let mut translated = OpenAiToAnthropicStream::new();
        assert!(!translated.feed(wire).is_empty());
        assert!(!translated.feed(b"data: [DONE]\r\r").is_empty());
        assert!(translated.finish().is_empty());
        assert!(!translated.saw_error());
    }

    #[test]
    fn usage_without_choices_is_stream_only_and_plain_errors_fault() {
        let wire = b"data: {\"usage\":{\"completion_tokens\":17}}\n\ndata: [DONE]\n\n";
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        assert_eq!(gate.feed(wire), wire);
        assert!(!is_answer_body(
            AnswerShape::Chat,
            &json!({"usage":{"completion_tokens":17}})
        ));
        for kind in ["type", "object"] {
            let unknown = json!({(kind):"future","usage":{"completion_tokens":17}});
            assert_eq!(
                judge_frame(AnswerShape::Chat, &unknown.to_string()).0,
                FrameVerdict::Drop
            );
        }
        let mut translated = OpenAiToAnthropicStream::new();
        let frames = parse_data_frames(&translated.feed(wire));
        assert!(frames.iter().any(|f| f["usage"]["output_tokens"] == 17));
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        assert!(gate.feed(b"provider failed: zirconium\n\n").is_empty());
        let out = String::from_utf8(gate.finish()).unwrap();
        assert!(gate.saw_error() && out.contains("error") && !out.contains("zirconium"));
        assert!(gate.finish().is_empty());
    }

    #[test]
    fn direct_stream_metadata_cannot_override_the_answer() {
        for (shape, api, data, event) in [
            (
                AnswerShape::Anthropic,
                ApiFormat::Anthropic,
                r#"{"type":"ping"}"#,
                "event: ping\n",
            ),
            (
                AnswerShape::Responses,
                ApiFormat::Openai,
                r#"{"type":"response.completed"}"#,
                "event: response.completed\n",
            ),
            (
                AnswerShape::Chat,
                ApiFormat::Openai,
                r#"{"type":"x\nid: fake","choices":[{}]}"#,
                "",
            ),
        ] {
            let wire = format!(
                "id: private\revent: error\nretry: 25\r\nfoo: private\ndata: {data}\nevent: error\n\n"
            );
            let mut gate = DirectStreamGate::new(shape, api, "m");
            let mut out = Vec::new();
            for chunk in wire.as_bytes().chunks(3) {
                out.extend(gate.feed(chunk));
            }
            out.extend(gate.finish());
            assert_eq!(out, format!("{event}data: {data}\n\n").as_bytes());
        }
    }

    #[test]
    fn dropping_metadata_preserves_a_mixed_line_ending_boundary() {
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let out = gate.feed(b"data: {\"choices\":[{}]}\rid: private\n\ndata: [DONE]\n\n");
        assert_eq!(out, b"data: {\"choices\":[{}]}\r\n\ndata: [DONE]\n\n");
    }

    #[test]
    fn terminal_fault_stops_all_stream_readers() {
        let wire = b"data: {\"error\":{\"message\":\"no\"}}\n\n";
        let mut direct = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let mut chat = AnthropicToOpenAiStream::new(false);
        let mut messages = OpenAiToAnthropicStream::new();
        assert!(!direct.feed(wire).is_empty());
        assert!(!chat.feed(wire).is_empty());
        assert!(!messages.feed(wire).is_empty());
        assert!(direct.close_upstream());
        assert!(chat.close_upstream());
        assert!(messages.close_upstream());
    }

    #[test]
    fn test_direct_gate_framing_bom_comments_and_cr() {
        // BOM at the start is taken off; comments become our own
        // keep-alive; CR, LF, and CRLF all end lines; what passes goes
        // on byte for byte.
        let wire = "\u{FEFF}: provider note\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\r\n\r\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\r\r\
             data: [DONE]\n\n";
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let mut out = gate.feed(wire.as_bytes());
        out.extend_from_slice(&gate.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            !text.contains("provider note"),
            "provider comment went on: {text:?}"
        );
        let wanted = ":\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\r\n\r\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\r\r\
             data: [DONE]\n\n";
        assert_eq!(text, wanted);
        assert!(!gate.saw_error());

        // The same wire byte by byte agrees with the whole feed.
        let mut split = Vec::new();
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        for byte in wire.as_bytes() {
            split.extend_from_slice(&gate.feed(std::slice::from_ref(byte)));
        }
        split.extend_from_slice(&gate.finish());
        assert_eq!(split, wanted.as_bytes());

        // An interior lone CR is a line ending too: the error data after
        // it is judged, not passed.
        let wire = ": x\rdata: {\"error\":{\"message\":\"zirconium boom\"}}\n\n";
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let mut out = gate.feed(wire.as_bytes());
        out.extend_from_slice(&gate.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(gate.saw_error());
        assert!(!text.contains("zirconium"), "{text:?}");
        assert!(text.contains("internal server error"), "{text:?}");

        // Empty events are dropped silently.
        let wire = "\n\ndata: {\"choices\":[{\"delta\":{}}]}\n\n\n\n";
        let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let mut out = gate.feed(wire.as_bytes());
        out.extend_from_slice(&gate.finish());
        assert_eq!(out, b"data: {\"choices\":[{\"delta\":{}}]}\n\n");
    }

    /// 200 made-up frames through the gate, each cut at every byte: none
    /// of the marked words goes on, ordinary frames pass (a provider
    /// event line is dropped for Chat), and every split agrees with
    /// the whole feed.
    #[test]
    fn test_direct_gate_fuzz_200_made_up_frames() {
        const MARKERS: [&str; 4] = ["zirconium", "quartzite", "user_acct_99", "kvetching"];
        // 28 hostile payloads: every one faults (an error in it, no JSON,
        // no object, cut off, odd escapes). The empty one is dropped
        // silently.
        let hostile: [&str; 28] = [
            r#"{"error":{"message":"zirconium quartzite user_acct_99","code":500},}"#,
            r#"{"error":{"message":"zirconium quartzite user_acct_99"#,
            "upstream error: zirconium quartzite user_acct_99",
            r#"{"error":{"message":"zirconium \q quartzite"}}"#,
            "data: {\"error\":{\"message\":\"kvetching\"}}",
            r#"[{"error":{"message":"zirconium quartzite"}}]"#,
            r#"{"object":"error","message":"zirconium quartzite"}"#,
            r#"{"type":"error","error":{"type":"api_error","message":"zirconium"}}"#,
            "{\"error\":{\"message\":\"line\u{1}end zirconium\"}}",
            "{\"error\":{\"message\":\"nul\u{0}byte zirconium\"}}",
            "zirconium",
            "",
            r#"{"choices":[{"delta":{}}],"error":{"message":"kvetching"}}"#,
            r#"{"type":"response.failed","response":{"error":{"message":"zirconium"}}}"#,
            "\u{FEFF}{\"choices\":[]}",
            "{\"a\":\"b\"c\"}",
            "{\"a\":\"b\\}",
            "{\"a\":\"\\u12\"}",
            "{\"a\":\"\\x41\"}",
            "42",
            "\"just a string zirconium\"",
            "true",
            "null",
            "[DONE",
            "[done]",
            r#"{"type":"error"}"#,
            r#"{"choices":[],"error":false}"#,
            r#"{"error":0}"#,
        ];
        // 12 ordinary payloads: marker-free, every one passes.
        let ordinary: [&str; 12] = [
            r#"{"choices":[{"index":0,"delta":{"content":"hello"}}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#,
            r#"{"choices":[{"delta":{}}],"error":null,"id":"c1"}"#,
            "[DONE]",
            r#"{"choices":[{"delta":{"content":"esc \u00e9 \u4e2d \\ \" quote"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1"}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            r#"{"choices":[{"delta":{"role":"assistant"}}]}"#,
            r#"{"choices":[{"delta":{"content":""}}]}"#,
            "  [DONE]  ",
            r#"{"choices":[],"usage":{"prompt_tokens":1,"prompt_tokens_details":{"cached_tokens":1}}}"#,
            r#"{"choices":[{"delta":{"content":"x"},"refusal":null}]}"#,
        ];
        // Five framings: LF, CRLF, lone CR, with an event line, with a
        // provider comment (dropped: ours goes on instead).
        let endings = ["\n", "\r\n", "\r"];
        // (wire, passes, silent): silent frames are dropped without a fault.
        let mut frames: Vec<(String, bool, bool)> = Vec::new();
        for (payload, passes) in hostile
            .iter()
            .map(|payload| (*payload, false))
            .chain(ordinary.iter().map(|payload| (*payload, true)))
        {
            let silent = !passes && payload.trim().is_empty();
            for ending in &endings {
                frames.push((format!("data: {payload}{ending}{ending}"), passes, silent));
            }
            frames.push((format!("event: note\ndata: {payload}\n\n"), passes, silent));
            frames.push((format!(": note\ndata: {payload}\n\n"), passes, silent));
        }
        assert_eq!(frames.len(), 200, "two hundred made-up frames");
        for (at, (wire, passes, silent)) in frames.iter().enumerate() {
            // Whole.
            let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
            let mut whole = gate.feed(wire.as_bytes());
            whole.extend_from_slice(&gate.finish());
            let text = String::from_utf8_lossy(&whole);
            for marker in MARKERS {
                assert!(
                    !text.contains(marker),
                    "frame {at}: {marker} went on: {wire:?} -> {text:?}"
                );
            }
            if *passes {
                let wanted = wire
                    .strip_prefix(": note\n")
                    .or_else(|| wire.strip_prefix("event: note\n"))
                    .unwrap_or(wire);
                assert_eq!(whole, wanted.as_bytes(), "frame {at} must pass: {wire:?}");
                assert!(!gate.saw_error(), "frame {at} faulted");
            } else if *silent {
                assert!(!gate.saw_error(), "frame {at}: empty faults: {wire:?}");
            } else {
                assert!(gate.saw_error(), "frame {at} passed: {wire:?}");
            }
            // Every 2-way split agrees with the whole feed.
            for cut in 1..wire.len() {
                let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
                let mut split = gate.feed(&wire.as_bytes()[..cut]);
                split.extend_from_slice(&gate.feed(&wire.as_bytes()[cut..]));
                split.extend_from_slice(&gate.finish());
                assert_eq!(split, whole, "frame {at} cut at byte {cut}: {wire:?}");
            }
        }
    }

    /// 50 ordinary streams of every API through the gate: byte for byte,
    /// whole and split.
    #[test]
    fn test_direct_gate_50_ordinary_streams_pass_byte_for_byte() {
        for shape in [
            AnswerShape::Chat,
            AnswerShape::Responses,
            AnswerShape::Anthropic,
        ] {
            let client_api = match shape {
                AnswerShape::Anthropic => ApiFormat::Anthropic,
                _ => ApiFormat::Openai,
            };
            for n in 0..50 {
                let wire = ordinary_stream(shape, n);
                let mut gate = DirectStreamGate::new(shape, client_api, "m");
                let mut whole = gate.feed(wire.as_bytes());
                whole.extend_from_slice(&gate.finish());
                assert_eq!(whole, wire.as_bytes(), "{shape:?} stream {n}");
                assert!(!gate.saw_error(), "{shape:?} stream {n} faulted");
                for cut in [wire.len() / 3, wire.len() / 2, wire.len() - 1] {
                    let mut gate = DirectStreamGate::new(shape, client_api, "m");
                    let mut split = gate.feed(&wire.as_bytes()[..cut]);
                    split.extend_from_slice(&gate.feed(&wire.as_bytes()[cut..]));
                    split.extend_from_slice(&gate.finish());
                    assert_eq!(split, whole, "{shape:?} stream {n} cut at {cut}");
                }
            }
        }
    }

    /// One ordinary stream of an API, varied by `n`: answer frames only,
    /// no comments, so it must pass byte for byte.
    fn ordinary_stream(shape: AnswerShape, n: usize) -> String {
        match shape {
            AnswerShape::Chat => {
                let mut wire = format!(
                    "data: {{\"id\":\"c{n}\",\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\"}}}}]}}\n\n"
                );
                for part in 0..=n % 3 {
                    wire.push_str(&format!(
                        "data: {{\"id\":\"c{n}\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"hello {n}-{part}\"}}}}]}}\n\n"
                    ));
                }
                if n.is_multiple_of(2) {
                    wire.push_str(&format!(
                        "data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{n},\"completion_tokens\":1}}}}\n\n"
                    ));
                }
                wire.push_str("data: [DONE]\n\n");
                wire
            }
            AnswerShape::Responses => {
                let mut wire = format!(
                    "data: {{\"type\":\"response.created\",\"sequence_number\":0,\"response\":{{\"id\":\"r{n}\",\"status\":\"in_progress\"}}}}\n\n"
                );
                let deltas = [
                    "response.output_text.delta",
                    "response.output_item.added",
                    "response.content_part.added",
                    "response.function_call_arguments.delta",
                    "response.audio_transcript.delta",
                ];
                for (at, name) in deltas.iter().cycle().take(n % 4 + 1).enumerate() {
                    wire.push_str(&format!(
                        "data: {{\"type\":\"{name}\",\"sequence_number\":{},\"delta\":\"part {n}-{at}\"}}\n\n",
                        at + 1
                    ));
                }
                wire.push_str(&format!(
                    "data: {{\"type\":\"response.completed\",\"sequence_number\":99,\"response\":{{\"id\":\"r{n}\",\"status\":\"completed\",\"error\":null}}}}\n\n"
                ));
                wire
            }
            _ => {
                let mut wire = format!(
                    "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m{n}\",\"model\":\"m\",\"usage\":{{\"input_tokens\":{n}}}}}}}\n\n"
                );
                wire.push_str(
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                );
                for part in 0..=n % 3 {
                    wire.push_str(&format!(
                        "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"hello {n}-{part}\"}}}}\n\n"
                    ));
                }
                if n.is_multiple_of(3) {
                    wire.push_str("event: ping\ndata: {\"type\":\"ping\"}\n\n");
                }
                wire.push_str(&format!(
                    "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":{n}}}}}\n\n"
                ));
                wire.push_str("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
                wire
            }
        }
    }

    #[test]
    fn test_anthropic_stream_converts_text_parallel_tools_usage_and_done() {
        let events = [
            anthropic_event(
                "message_start",
                &json!({"type": "message_start",
                    "message": {"id": "msg_up", "model": "up-a",
                        "usage": {"input_tokens": 9, "output_tokens": 0}}}),
            ),
            anthropic_event(
                "content_block_start",
                &json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
            ),
            anthropic_event(
                "content_block_delta",
                &json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "hi"}}),
            ),
            anthropic_event(
                "content_block_start",
                &json!({"type": "content_block_start", "index": 1,
                    "content_block": {"type": "tool_use", "id": "call_1", "name": "add"}}),
            ),
            anthropic_event(
                "content_block_delta",
                &json!({"type": "content_block_delta", "index": 1,
                    "delta": {"type": "input_json_delta", "partial_json": "{\"a\":"}}),
            ),
            anthropic_event(
                "content_block_start",
                &json!({"type": "content_block_start", "index": 2,
                    "content_block": {"type": "tool_use", "id": "call_2", "name": "mul"}}),
            ),
            anthropic_event(
                "content_block_delta",
                &json!({"type": "content_block_delta", "index": 2,
                    "delta": {"type": "input_json_delta", "partial_json": "{\"a\":2}"}}),
            ),
            anthropic_event(
                "content_block_delta",
                &json!({"type": "content_block_delta", "index": 1,
                    "delta": {"type": "input_json_delta", "partial_json": "1}"}}),
            ),
            anthropic_event(
                "message_delta",
                &json!({"type": "message_delta",
                    "delta": {"stop_reason": "tool_use"},
                    "usage": {"output_tokens": 4}}),
            ),
            anthropic_event("message_stop", &json!({"type": "message_stop"})),
        ];
        let mut stream = AnthropicToOpenAiStream::new(true);
        let frames = run_feed(&events, &mut |chunk| stream.feed(chunk));
        let tail = stream.finish();
        assert!(tail.is_empty(), "message_stop already closed the stream");

        assert_eq!(frames[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(frames[0]["id"], "msg_up");
        assert_eq!(frames[0]["model"], "up-a");
        assert_eq!(frames[1]["choices"][0]["delta"]["content"], "hi");
        assert_eq!(
            frames[2]["choices"][0]["delta"]["tool_calls"][0]["index"],
            0
        );
        assert_eq!(
            frames[2]["choices"][0]["delta"]["tool_calls"][0]["id"],
            "call_1"
        );
        assert_eq!(
            frames[2]["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            "add"
        );
        assert_eq!(
            frames[3]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{\"a\":"
        );
        assert_eq!(
            frames[4]["choices"][0]["delta"]["tool_calls"][0]["index"],
            1
        );
        assert_eq!(
            frames[4]["choices"][0]["delta"]["tool_calls"][0]["id"],
            "call_2"
        );
        // The fragment for the first call still maps to tool index 0.
        assert_eq!(
            frames[6]["choices"][0]["delta"]["tool_calls"][0]["index"],
            0
        );
        assert_eq!(
            frames[6]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "1}"
        );
        let finish = frames.len() - 3;
        assert_eq!(frames[finish]["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(frames[finish + 1]["usage"]["prompt_tokens"], 9);
        assert_eq!(frames[finish + 1]["usage"]["completion_tokens"], 4);
        assert_eq!(frames[finish + 2], Value::String("[DONE]".into()));
        assert_eq!(stream.dropped_fields(), 0);
        assert!(!stream.saw_error());
    }

    #[test]
    fn test_anthropic_stream_without_usage_flag_omits_the_usage_chunk() {
        let events = [
            anthropic_event(
                "message_start",
                &json!({"type": "message_start", "message": {}}),
            ),
            anthropic_event("message_stop", &json!({"type": "message_stop"})),
        ];
        let mut stream = AnthropicToOpenAiStream::new(false);
        let frames = run_feed(&events, &mut |chunk| stream.feed(chunk));
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1]["choices"][0]["finish_reason"], "stop");
        assert_eq!(frames[2], Value::String("[DONE]".into()));
    }

    #[test]
    fn test_openai_stream_converts_text_parallel_tools_usage_and_stop() {
        let chunks = [
            openai_chunk(&json!({"id": "chatcmpl_up", "model": "up-o",
                "choices": [{"index": 0, "delta": {"role": "assistant"}}]})),
            openai_chunk(&json!({"id": "chatcmpl_up", "model": "up-o",
                "choices": [{"index": 0, "delta": {"content": "hi"}}]})),
            openai_chunk(&json!({"id": "chatcmpl_up", "model": "up-o",
            "choices": [{"index": 0, "delta": {"tool_calls": [
                {"index": 0, "id": "call_1", "type": "function",
                 "function": {"name": "add", "arguments": "{\"a\":"}},
            ]}}]})),
            openai_chunk(&json!({"id": "chatcmpl_up", "model": "up-o",
            "choices": [{"index": 0, "delta": {"tool_calls": [
                {"index": 1, "id": "call_2", "type": "function",
                 "function": {"name": "mul", "arguments": "{\"a\":2}"}},
            ]}}]})),
            openai_chunk(&json!({"id": "chatcmpl_up", "model": "up-o",
            "choices": [{"index": 0, "delta": {"tool_calls": [
                {"index": 0, "function": {"arguments": "1}"}},
            ]}}]})),
            openai_chunk(&json!({"id": "chatcmpl_up", "model": "up-o",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 8, "completion_tokens": 6}})),
            "data: [DONE]\n\n".to_string(),
        ];
        let mut stream = OpenAiToAnthropicStream::new();
        let frames = run_feed(&chunks, &mut |chunk| stream.feed(chunk));
        let tail = stream.finish();
        assert!(tail.is_empty(), "[DONE] already closed the stream");

        assert_eq!(frames[0]["type"], "message_start");
        assert_eq!(frames[0]["message"]["id"], "chatcmpl_up");
        assert_eq!(frames[0]["message"]["model"], "up-o");
        assert_eq!(frames[1]["type"], "content_block_start");
        assert_eq!(frames[1]["content_block"]["type"], "text");
        assert_eq!(frames[2]["delta"]["text"], "hi");
        assert_eq!(frames[3]["content_block"]["type"], "tool_use");
        assert_eq!(frames[3]["content_block"]["id"], "call_1");
        assert_eq!(frames[4]["delta"]["partial_json"], "{\"a\":");
        assert_eq!(frames[5]["content_block"]["id"], "call_2");
        // The fragment for the first call maps back to its block.
        assert_eq!(frames[7]["index"], frames[3]["index"]);
        assert_eq!(frames[7]["delta"]["partial_json"], "1}");
        // Every opened block (text + two parallel tool blocks) gets
        // exactly one stop before the message ends.
        let stops: Vec<&Value> = frames
            .iter()
            .filter(|f| f.get("type").and_then(|t| t.as_str()) == Some("content_block_stop"))
            .collect();
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[0]["index"], 0);
        assert_eq!(stops[1]["index"], 1);
        assert_eq!(stops[2]["index"], 2);
        let first_stop = frames
            .iter()
            .position(|f| f.get("type").and_then(|t| t.as_str()) == Some("content_block_stop"))
            .unwrap();
        let stop = frames.len() - 2;
        assert!(first_stop < stop, "stops precede message_delta");
        assert_eq!(frames[stop]["delta"]["stop_reason"], "tool_use");
        assert_eq!(frames[stop]["usage"]["input_tokens"], 8);
        assert_eq!(frames[stop]["usage"]["output_tokens"], 6);
        assert_eq!(frames[stop + 1]["type"], "message_stop");
        assert_eq!(stream.dropped_fields(), 0);
        assert!(!stream.saw_error());
    }

    #[test]
    fn test_injected_created_reaches_stream_output() {
        let wire = anthropic_event(
            "message_start",
            &json!({"type": "message_start", "message": {"id": "m", "model": "a"}}),
        );
        let mut stream = AnthropicToOpenAiStream::with_created(false, 1);
        let output = stream.feed(wire.as_bytes());
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("\"created\":1,"), "{text}");
    }

    #[test]
    fn test_split_events_survive_every_feed_boundary() {
        // Every 2-way split of the wire bytes must translate exactly like
        // the unfragmented stream; in particular a chunk that ends right
        // after a data line must not lose the in-progress event.
        let anthropic_wire = [
            anthropic_event(
                "message_start",
                &json!({"type": "message_start", "message": {"id": "m", "model": "a"}}),
            ),
            anthropic_event(
                "content_block_delta",
                &json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "hello"}}),
            ),
            anthropic_event("message_stop", &json!({"type": "message_stop"})),
        ]
        .join("");
        // One fixed clock for every A->O stream: `created` would otherwise be
        // `now_secs()` per stream and the loop could cross a second boundary.
        const FIXED_CREATED: u64 = 1_700_000_000;
        let reference = {
            let mut stream = AnthropicToOpenAiStream::with_created(false, FIXED_CREATED);
            let mut out = stream.feed(anthropic_wire.as_bytes());
            out.extend_from_slice(&stream.finish());
            out
        };
        for i in 1..anthropic_wire.len() {
            let mut stream = AnthropicToOpenAiStream::with_created(false, FIXED_CREATED);
            let mut out = stream.feed(&anthropic_wire.as_bytes()[..i]);
            out.extend_from_slice(&stream.feed(&anthropic_wire.as_bytes()[i..]));
            out.extend_from_slice(&stream.finish());
            assert_eq!(out, reference, "A->O split at byte {i}");
        }

        let openai_wire = [
            openai_chunk(&json!({"id": "c", "model": "o",
                "choices": [{"index": 0, "delta": {"content": "hello"}}]})),
            "data: [DONE]\n\n".to_string(),
        ]
        .join("");
        // One fixed id for every O->A stream (mirrors the A->O fixed clock;
        // here the id is overwritten by the input chunk id "c" anyway).
        const FIXED_ID: &str = "msg_fixed";
        let reference = {
            let mut stream = OpenAiToAnthropicStream::with_id(FIXED_ID.to_string());
            let mut out = stream.feed(openai_wire.as_bytes());
            out.extend_from_slice(&stream.finish());
            out
        };
        for i in 1..openai_wire.len() {
            let mut stream = OpenAiToAnthropicStream::with_id(FIXED_ID.to_string());
            let mut out = stream.feed(&openai_wire.as_bytes()[..i]);
            out.extend_from_slice(&stream.feed(&openai_wire.as_bytes()[i..]));
            out.extend_from_slice(&stream.finish());
            assert_eq!(out, reference, "O->A split at byte {i}");
        }
    }

    #[test]
    fn routebig_live_streams_release_large_event_room() {
        let total = Arc::new(AtomicUsize::new(0));
        let mut streams: Vec<_> = (0..3)
            .map(|_| {
                let mut gate = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
                gate.pending_reservation = EventReservation::new(total.clone(), 64 << 20);
                gate
            })
            .collect();
        let event = format!(
            "data: {{\"choices\":[{{}}],\"padding\":\"{}\"}}\n\n",
            "x".repeat((16 << 20) - 128)
        );
        for gate in &mut streams {
            let output = gate.feed(event.as_bytes());
            assert!(!gate.saw_error());
            assert_eq!(output, event.as_bytes());
            assert_eq!(total.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn routebig_direct_pending_budget_refuses_and_releases() {
        let total = Arc::new(AtomicUsize::new(0));
        let mut first = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        let mut second = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        first.pending_reservation = EventReservation::new(total.clone(), 30);
        second.pending_reservation = EventReservation::new(total.clone(), 30);
        assert!(first.feed(b"data: {\"choices\":[").is_empty());
        let fault = second.feed(b"data: {\"choices\":[");
        assert!(String::from_utf8_lossy(&fault).contains("gateway_busy"));
        assert!(second.local_busy());
        assert!(!first.local_busy());
        let mut out = first.feed(b"{}]}\n\n");
        out.extend(first.finish());
        assert!(String::from_utf8_lossy(&out).contains("choices"));
        drop(first);
        drop(second);
        assert_eq!(total.load(Ordering::Acquire), 0);
        let mut dropped = DirectStreamGate::new(AnswerShape::Chat, ApiFormat::Openai, "m");
        dropped.pending_reservation = EventReservation::new(total.clone(), 30);
        dropped.feed(b"data: partial");
        assert!(total.load(Ordering::Acquire) > 0);
        drop(dropped);
        assert_eq!(total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn routebig_translator_pending_budget_refuses_and_releases() {
        let total = Arc::new(AtomicUsize::new(0));
        let mut first = OpenAiToAnthropicStream::new();
        let mut second = OpenAiToAnthropicStream::new();
        first.split.pending_reservation = EventReservation::new(total.clone(), 30);
        second.split.pending_reservation = EventReservation::new(total.clone(), 30);
        assert!(first.feed(b"data: {\"choices\":[").is_empty());
        let fault = second.feed(b"data: {\"choices\":[");
        assert!(String::from_utf8_lossy(&fault).contains("gateway_busy"));
        assert!(second.close_upstream());
        let mut out = first.feed(b"{}]}\n\n");
        out.extend(first.feed(b"data: [DONE]\n\n"));
        out.extend(first.finish());
        assert!(String::from_utf8_lossy(&out).contains("message_stop"));
        drop(first);
        drop(second);
        assert_eq!(total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn routebig_direct_oversized_event_faults() {
        let mut gate = DirectStreamGate::new(AnswerShape::Responses, ApiFormat::Openai, "m");
        let mut event = b"data: ".to_vec();
        event.resize(17 << 20, b'x');
        event.extend_from_slice(b"\n\n");
        let out = gate.feed(&event);
        assert!(String::from_utf8_lossy(&out).contains("event_too_large"));
        assert!(gate.saw_error());
        assert!(gate.close_upstream());
        assert!(gate.feed(b"data: [DONE]\n\n").is_empty());
    }

    #[test]
    fn test_oversized_event_is_dropped_not_forwarded() {
        let big = "x".repeat(17 << 20);
        let huge = format!(
            "data: {{\"type\":\"content_block_delta\",\"delta\":{{\"text\":\"{big}\"}}}}\n\n"
        );
        let mut stream = AnthropicToOpenAiStream::new(false);
        let out = stream.feed(huge.as_bytes());
        assert!(String::from_utf8_lossy(&out).contains("event_too_large"));
        assert!(stream.saw_error());
        assert!(stream.close_upstream());
    }

    #[test]
    fn test_truncated_streams_signal_error_not_success() {
        // A->O: start + text delta, but the upstream never sends
        // message_stop: the client must see an error, never a finish.
        let mut stream = AnthropicToOpenAiStream::new(false);
        let mut out = stream
            .feed(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n");
        out.extend_from_slice(&stream.feed(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
        ));
        out.extend_from_slice(&stream.finish());
        let frames = parse_data_frames(&out);
        assert!(stream.saw_error(), "truncated A->O stream marks failure");
        assert!(
            frames.iter().any(|f| f.get("error").is_some()),
            "truncated A->O stream ends in an error, got {frames:?}"
        );
        assert!(
            !frames.iter().any(|f| f
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("finish_reason"))
                .is_some_and(|r| !r.is_null())),
            "no successful finish for a truncated stream"
        );

        // Garbage ends the stream at once with our fault frame: the one
        // judging function faults what is not an answer frame.
        let mut stream = AnthropicToOpenAiStream::new(false);
        let out = stream.feed(b"data: not-json\n\n");
        let frames = parse_data_frames(&out);
        assert!(stream.saw_error(), "garbage faults the stream at feed");
        assert!(
            frames.iter().any(|f| f.get("error").is_some()),
            "garbage ends in our fault frame, got {frames:?}"
        );
        assert!(stream.finish().is_empty(), "nothing after the fault");
        // An unknown frame without an error is dropped and counted, and
        // the stream goes on.
        let mut stream = AnthropicToOpenAiStream::new(false);
        let out = stream.feed(
            b"event: future\ndata: {\"type\":\"future_event\",\"note\":\"new\"}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        assert!(!stream.saw_error(), "an unknown frame faults nothing");
        assert_eq!(stream.dropped_fields(), 1);
        let frames = parse_data_frames(&out);
        assert!(
            frames.iter().any(|f| f
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("finish_reason"))
                .is_some_and(|r| !r.is_null())),
            "the stream still finishes, got {frames:?}"
        );

        // O->A: chunks arrive but [DONE] never does.
        let mut stream = OpenAiToAnthropicStream::new();
        let mut out = stream
            .feed(b"data: {\"id\":\"c\",\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n");
        out.extend_from_slice(&stream.finish());
        let frames = parse_data_frames(&out);
        assert!(stream.saw_error(), "truncated O->A stream marks failure");
        assert!(
            frames
                .iter()
                .any(|f| f.get("type").and_then(|t| t.as_str()) == Some("error")),
            "truncated O->A stream ends in an error, got {frames:?}"
        );
        assert!(
            !frames
                .iter()
                .any(|f| f.get("type").and_then(|t| t.as_str()) == Some("message_stop")),
            "no message_stop for a truncated stream"
        );
    }

    #[test]
    fn test_stream_error_events_translate_and_mark_failure() {
        let mut forward = AnthropicToOpenAiStream::new(false);
        let out = forward.feed(
            b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
        );
        let frames = parse_data_frames(&out);
        assert_eq!(frames[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(
            frames[1]["error"]["message"],
            "the provider had an internal server error; ask again later"
        );
        assert_eq!(frames[1]["error"]["type"], "server_error");
        assert_eq!(frames[1]["error"]["code"], "server_error");
        assert!(forward.saw_error());

        let mut backward = OpenAiToAnthropicStream::new();
        let out = backward.feed(
            b"data: {\"error\":{\"message\":\"bad\",\"type\":\"invalid_request_error\"}}\n\n",
        );
        let frames = parse_data_frames(&out);
        assert_eq!(frames[0]["type"], "message_start");
        assert_eq!(
            frames[1]["error"]["message"],
            "the provider had an internal server error; ask again later"
        );
        assert_eq!(frames[1]["error"]["type"], "api_error");
        assert!(backward.saw_error());
    }
}

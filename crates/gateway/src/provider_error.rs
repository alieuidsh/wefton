//! A provider's refusal as a closed kind: no word of the provider goes on.
//!
//! The fault is made from the status and from known values of `type` / `code`
//! (compared, never copied); the message text may be looked at for known
//! phrases, never copied. Every receiver — the client in both forms, a stream
//! cut by an error, the state owner, the request log, the leader's notice,
//! the traces — renders from this type alone, so a hostile body has nowhere
//! to pass its words. Exceptions are `wefton api-route check`, where the
//! person asks for the provider's own words, and a stream's first-choice
//! error message, which is passed to the client with a 4 KiB limit.

use serde_json::Value;

/// How a provider's error body ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorEnd {
    /// Read whole, to the body's end.
    Whole,
    /// Cut at the read limit.
    Cut,
    /// The connection ended before the body was whole.
    Broken,
}

/// A provider's refusal, without any string in it: the kind, the status
/// number seen, and for a busy provider the seconds it named. Made by
/// [`ProviderFault::of`] for an HTTP refusal and by
/// [`ProviderFault::of_frame`] for an error frame in a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderFault {
    /// The provider is busy (429): it serves again later.
    Busy {
        status: u16,
        retry_after_secs: Option<u64>,
    },
    /// The account behind this entry is spent: no waiting helps.
    UsedUp { status: u16 },
    /// The key was refused.
    KeyRefused { status: u16 },
    /// The entry's model is not there: the next entry may have one.
    ModelUnknown { status: u16 },
    /// The conversation is past the model's maximum context length.
    ContextTooLong { status: u16 },
    /// The content was refused.
    ContentRefused { status: u16 },
    /// The request was refused in another way: the caller's own fault.
    RequestRefused { status: u16 },
    /// The provider failed on its side.
    ServerTrouble { status: u16 },
    /// The refusal could not be read: cut, broken, or no HTTP answer at all.
    Unreadable { status: u16 },
}

impl ProviderFault {
    /// Classify an HTTP refusal: the `status` seen, the `body` read with `end`,
    /// and `model`, the entry's own model name, to tell a missing model from
    /// a refused request. `retry_after_secs` is the seconds the provider named
    /// in its `retry-after` header, if any. Only a body read whole is looked
    /// at; anything else is [`ProviderFault::Unreadable`].
    pub(crate) fn of(
        status: u16,
        body: &str,
        model: &str,
        end: ErrorEnd,
        retry_after_secs: Option<u64>,
    ) -> Self {
        if end != ErrorEnd::Whole {
            return Self::Unreadable { status };
        }
        let signals = Signals::of(body);
        Self::with(
            status,
            classify(Some(status), &signals, model),
            retry_after_secs,
        )
    }

    /// Classify an error frame found in a stream, where no HTTP status of the
    /// refusal is known: a numeric `code` in the frame (400-599) stands for
    /// it, else the kind's own status. `model` is the entry's own model name.
    pub(crate) fn of_frame(payload: &str, model: &str) -> Self {
        let signals = Signals::of(payload);
        let hint = signals.numeric_code();
        let kind = classify(hint, &signals, model);
        Self::with(hint.unwrap_or(kind.default_status()), kind, None)
    }

    fn with(status: u16, kind: Kind, retry_after_secs: Option<u64>) -> Self {
        match kind {
            Kind::Busy => Self::Busy {
                status,
                retry_after_secs,
            },
            Kind::UsedUp => Self::UsedUp { status },
            Kind::KeyRefused => Self::KeyRefused { status },
            Kind::ModelUnknown => Self::ModelUnknown { status },
            Kind::ContextTooLong => Self::ContextTooLong { status },
            Kind::ContentRefused => Self::ContentRefused { status },
            Kind::RequestRefused => Self::RequestRefused { status },
            Kind::ServerTrouble => Self::ServerTrouble { status },
            Kind::Unreadable => Self::Unreadable { status },
        }
    }

    /// The status number seen with the refusal.
    pub(crate) fn status(&self) -> u16 {
        match *self {
            Self::Busy { status, .. }
            | Self::UsedUp { status }
            | Self::KeyRefused { status }
            | Self::ModelUnknown { status }
            | Self::ContextTooLong { status }
            | Self::ContentRefused { status }
            | Self::RequestRefused { status }
            | Self::ServerTrouble { status }
            | Self::Unreadable { status } => status,
        }
    }

    /// The one English sentence for this refusal: the client, the stream, the
    /// log, and the leader's English line all say exactly this. Fixed words of
    /// ours, except the seconds a busy provider named.
    pub(crate) fn sentence_en(&self) -> String {
        match *self {
            Self::Busy {
                retry_after_secs: Some(secs),
                ..
            } => format!(
                "the provider is busy: its rate limit is reached; ask again in {} seconds",
                secs.min(crate::router::MAX_BACKOFF_SECS)
            ),
            Self::Busy { .. } => {
                "the provider is busy: its rate limit is reached; ask again later".to_owned()
            }
            Self::UsedUp { .. } => {
                "the provider's account is spent: add credit or a new key, then ask again"
                    .to_owned()
            }
            Self::KeyRefused { .. } => {
                "the provider refused the key: store a working key, then ask again".to_owned()
            }
            Self::ModelUnknown { .. } => {
                "the provider has no such model: fix the model name, then ask again".to_owned()
            }
            // The words by which pi knows a conversation it must shorten by
            // itself: "prompt is too long", one of pi's OVERFLOW_PATTERNS
            // (`/prompt (?:is )?too long/i`), kept beside "maximum context
            // length" as the providers say it. The sentence matches in
            // every form we send (both APIs, answers and stream frames);
            // the OpenAI form also carries `context_length_exceeded`.
            Self::ContextTooLong { .. } => "the provider refused the request: the prompt is too long for the model's maximum context length; shorten the conversation and ask again".to_owned(),
            Self::ContentRefused { .. } => {
                "the provider refused the content: change the request and ask again".to_owned()
            }
            Self::RequestRefused { .. } => {
                "the provider refused the request: change the request and ask again".to_owned()
            }
            Self::ServerTrouble { .. } => {
                "the provider had an internal server error; ask again later".to_owned()
            }
            Self::Unreadable { .. } => {
                "the provider's error could not be read; ask again later".to_owned()
            }
        }
    }

    /// The same sentence for the leader's own line, in Traditional Chinese.
    pub(crate) fn sentence_zh(&self) -> &'static str {
        match self {
            Self::Busy { .. } => "供應商忙碌：已達速率限制；請稍後再試",
            Self::UsedUp { .. } => "供應商帳戶餘額用盡：請加值或更換金鑰後再試",
            Self::KeyRefused { .. } => "供應商拒絕此金鑰：請設定有效的金鑰後再試",
            Self::ModelUnknown { .. } => "供應商沒有此模型：請修正模型名稱後再試",
            Self::ContextTooLong { .. } => {
                "供應商拒絕此請求：對話已超過模型的最大上下文長度；請縮短對話後再試"
            }
            Self::ContentRefused { .. } => "供應商拒絕此內容：請修改請求後再試",
            Self::RequestRefused { .. } => "供應商拒絕此請求：請修改請求後再試",
            Self::ServerTrouble { .. } => "供應商發生內部伺服器錯誤；請稍後再試",
            Self::Unreadable { .. } => "無法讀取供應商的錯誤；請稍後再試",
        }
    }

    /// The refusal in the OpenAI form, with fixed `type` and `code` of ours.
    /// Standard shapes where one exists, so clients read the kind: in
    /// particular `context_length_exceeded`, by which pi shortens the
    /// conversation by itself.
    pub(crate) fn openai(&self) -> Value {
        let (kind, code) = match self {
            Self::Busy { .. } => ("rate_limit_error", "rate_limit_exceeded"),
            Self::UsedUp { .. } => ("invalid_request_error", "insufficient_quota"),
            Self::KeyRefused { .. } => ("authentication_error", "invalid_api_key"),
            Self::ModelUnknown { .. } => ("invalid_request_error", "model_not_found"),
            Self::ContextTooLong { .. } => ("invalid_request_error", "context_length_exceeded"),
            Self::ContentRefused { .. } => ("invalid_request_error", "content_policy_violation"),
            Self::RequestRefused { .. } => ("invalid_request_error", "bad_request"),
            Self::ServerTrouble { .. } => ("server_error", "server_error"),
            Self::Unreadable { .. } => ("server_error", "provider_unreadable"),
        };
        serde_json::json!({
            "error": {"message": self.sentence_en(), "type": kind, "code": code},
        })
    }

    /// The same refusal for a state lookup (`responses`, `conversations`):
    /// a missing model, a long context, or refused content are claims about
    /// a model request, never about a stored object, so they become the
    /// plain refused request.
    pub(crate) fn for_state(self) -> Self {
        match self {
            Self::ModelUnknown { status }
            | Self::ContextTooLong { status }
            | Self::ContentRefused { status } => Self::RequestRefused { status },
            kept => kept,
        }
    }

    /// The refusal in the Anthropic form, with a fixed `type` of ours.
    pub(crate) fn anthropic(&self) -> Value {
        let kind = match self {
            Self::Busy { .. } => "rate_limit_error",
            Self::UsedUp { .. } => "permission_error",
            Self::KeyRefused { .. } => "authentication_error",
            Self::ModelUnknown { .. } => "not_found_error",
            Self::ContextTooLong { .. }
            | Self::ContentRefused { .. }
            | Self::RequestRefused { .. } => "invalid_request_error",
            Self::ServerTrouble { .. } | Self::Unreadable { .. } => "api_error",
        };
        serde_json::json!({
            "type": "error",
            "error": {"type": kind, "message": self.sentence_en()},
        })
    }
}

/// The kind without its status, for classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Busy,
    UsedUp,
    KeyRefused,
    ModelUnknown,
    ContextTooLong,
    ContentRefused,
    RequestRefused,
    ServerTrouble,
    Unreadable,
}

impl Kind {
    /// The status a stream error frame of this kind carries when the frame
    /// names no numeric code of its own.
    fn default_status(&self) -> u16 {
        match self {
            Kind::Busy | Kind::UsedUp => 429,
            Kind::KeyRefused => 401,
            Kind::ModelUnknown => 404,
            Kind::ContextTooLong | Kind::ContentRefused | Kind::RequestRefused => 400,
            Kind::ServerTrouble => 500,
            Kind::Unreadable => 502,
        }
    }
}

/// Whose error shape a body wears, read off its exact structure: exact
/// `type` / `code` values are compared against that API's own table only.
/// OpenRouter speaks the OpenAI error shape, so it shares that table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorApi {
    Anthropic,
    Openai,
    Gemini,
    Nim,
}

/// Gemini's `error.status` values: the gRPC status names it reports.
/// Anything else in `status` is the OpenAI envelope's own field.
const GEMINI_STATUSES: &[&str] = &[
    "OK",
    "CANCELLED",
    "UNKNOWN",
    "INVALID_ARGUMENT",
    "DEADLINE_EXCEEDED",
    "NOT_FOUND",
    "ALREADY_EXISTS",
    "PERMISSION_DENIED",
    "RESOURCE_EXHAUSTED",
    "FAILED_PRECONDITION",
    "ABORTED",
    "OUT_OF_RANGE",
    "UNIMPLEMENTED",
    "INTERNAL",
    "UNAVAILABLE",
    "DATA_LOSS",
    "UNAUTHENTICATED",
];

/// The API of a parsed body, from its exact shape: Gemini carries a gRPC
/// `error.status`, Anthropic wears `{"type": "error", ...}`, NIM wears
/// the problem-details shape, everything else is the OpenAI envelope.
fn error_api(parsed: &Value) -> ErrorApi {
    let whole = match parsed {
        Value::Array(list) => list.first().unwrap_or(&Value::Null),
        other => other,
    };
    let Value::Object(obj) = whole else {
        return ErrorApi::Openai;
    };
    if obj
        .get("error")
        .and_then(|error| error.get("status"))
        .and_then(Value::as_str)
        .is_some_and(|status| GEMINI_STATUSES.contains(&status))
    {
        return ErrorApi::Gemini;
    }
    if obj.get("type").and_then(Value::as_str) == Some("error")
        && obj.get("error").is_some_and(|error| error.is_object())
    {
        return ErrorApi::Anthropic;
    }
    if obj.get("title").and_then(Value::as_str).is_some()
        && obj.get("detail").and_then(Value::as_str).is_some()
        && obj.get("status").and_then(Value::as_u64).is_some()
    {
        return ErrorApi::Nim;
    }
    ErrorApi::Openai
}

/// Exact `type` / `code` values per API, as our tests know them. Compared
/// whole, never in parts: `api_error` is one value, never `api` + `error`.
/// A value the table does not know says nothing: the status, and the known
/// message phrases, decide instead.
const ANTHROPIC_CODES: &[(&str, Kind)] = &[
    ("api_error", Kind::ServerTrouble),
    ("overloaded_error", Kind::ServerTrouble),
    ("rate_limit_error", Kind::Busy),
    ("authentication_error", Kind::KeyRefused),
    ("not_found_error", Kind::ModelUnknown),
];

const OPENAI_CODES: &[(&str, Kind)] = &[
    ("context_length_exceeded", Kind::ContextTooLong),
    ("model_not_found", Kind::ModelUnknown),
    ("model_decommissioned", Kind::ModelUnknown),
    ("unknown_model", Kind::ModelUnknown),
    ("invalid_model", Kind::ModelUnknown),
    ("content_policy_violation", Kind::ContentRefused),
    ("insufficient_quota", Kind::UsedUp),
    ("billing_hard_limit_reached", Kind::UsedUp),
    ("insufficient_funds", Kind::UsedUp),
    ("insufficient_balance", Kind::UsedUp),
    ("out_of_credits", Kind::UsedUp),
    ("insufficient_credits", Kind::UsedUp),
    ("rate_limit_exceeded", Kind::Busy),
    ("quota_exceeded", Kind::Busy),
    ("authentication_error", Kind::KeyRefused),
    ("invalid_api_key", Kind::KeyRefused),
    ("unauthorized", Kind::KeyRefused),
    ("forbidden", Kind::KeyRefused),
    ("api_key", Kind::KeyRefused),
    ("apikey", Kind::KeyRefused),
    ("api_error", Kind::ServerTrouble),
    ("overloaded_error", Kind::ServerTrouble),
    ("rate_limit_error", Kind::Busy),
    // Names something of the request: the caller's own, also when the
    // message names the model.
    ("unsupported_parameter", Kind::RequestRefused),
];

const GEMINI_CODES: &[(&str, Kind)] = &[
    ("NOT_FOUND", Kind::ModelUnknown),
    ("RESOURCE_EXHAUSTED", Kind::Busy),
    ("UNAUTHENTICATED", Kind::KeyRefused),
];

/// OpenRouter speaks the OpenAI error shape, and no value of its own is
/// known: its table is the OpenAI table.
const OPENROUTER_CODES: &[(&str, Kind)] = OPENAI_CODES;

/// NIM is known by its problem-details shape and its words; no exact code
/// of its own is known.
const NIM_CODES: &[(&str, Kind)] = &[];

/// One exact value shared by every API, known from provider reports:
/// the request itself is too large for the model's context.
const SHARED_CODES: &[(&str, Kind)] = &[("request_too_large", Kind::ContextTooLong)];

/// The kind one exact `type` / `code` value says: its own API's table
/// first, then the other tables. A code may cross envelopes — an
/// Anthropic frame may carry an OpenAI code after translation wrapped
/// it — and what it says does not change with the envelope. No value
/// in the tables says two kinds, so the order never decides.
fn exact_kind(api: ErrorApi, value: &str) -> Option<Kind> {
    if let Some((_, kind)) = SHARED_CODES.iter().find(|(known, _)| *known == value) {
        return Some(*kind);
    }
    let own = match api {
        ErrorApi::Anthropic => ANTHROPIC_CODES,
        ErrorApi::Openai => OPENAI_CODES,
        ErrorApi::Gemini => GEMINI_CODES,
        ErrorApi::Nim => NIM_CODES,
    };
    for table in [
        own,
        OPENROUTER_CODES,
        OPENAI_CODES,
        ANTHROPIC_CODES,
        GEMINI_CODES,
        NIM_CODES,
    ] {
        if let Some((_, kind)) = table.iter().find(|(known, _)| *known == value) {
            return Some(*kind);
        }
    }
    None
}

/// What classification looks at, parsed but never passed on: exact values
/// of `type` / `code` / `status` are compared against one table per API,
/// and the message text is looked at for known phrases. Transient: nothing
/// here leaves this module.
struct Signals {
    api: ErrorApi,
    names: Vec<String>,
    param: Option<String>,
    message: String,
    code_number: Option<u16>,
}

/// How much of a message the phrase look reads: known phrases stand at the
/// start. The rest is never read at all.
const MAX_LOOK_CHARS: usize = 8192;

impl Signals {
    /// The kind the refusal itself names: its `code` first, then its `type`
    /// and `status`. `None` when none of them is a value we know.
    fn said(&self) -> Option<Kind> {
        self.names
            .iter()
            .find_map(|name| exact_kind(self.api, name))
    }

    fn of(body: &str) -> Self {
        let mut signals = Self {
            api: ErrorApi::Openai,
            names: Vec::new(),
            param: None,
            message: body.chars().take(MAX_LOOK_CHARS).collect(),
            code_number: None,
        };
        let Ok(parsed) = serde_json::from_str::<Value>(body) else {
            return signals;
        };
        signals.api = error_api(&parsed);
        let whole = match &parsed {
            Value::Array(list) => list.first().unwrap_or(&Value::Null),
            other => other,
        };
        let own = match whole.get("error") {
            Some(Value::String(words)) => {
                signals.message = words.chars().take(MAX_LOOK_CHARS).collect();
                signals.code_of(whole.get("code"));
                return signals;
            }
            Some(error @ Value::Object(_)) => error,
            _ => whole,
        };
        signals.code_of(own.get("code"));
        for name in ["type", "status"] {
            if let Some(text) = own.get(name).and_then(Value::as_str) {
                signals.names.push(text.to_owned());
            }
        }
        signals.param = own.get("param").and_then(Value::as_str).map(str::to_owned);
        // Only the error's own message field is looked at, never the rest
        // of the body, which can name the person's account or quote the
        // request. A body that is no JSON is its own message.
        if let Some(message) = ["message", "detail", "title"]
            .iter()
            .find_map(|name| own.get(*name).and_then(|value| words(value, 0)))
        {
            signals.message = message.chars().take(MAX_LOOK_CHARS).collect();
        } else {
            signals.message.clear();
        }
        signals
    }

    fn code_of(&mut self, code: Option<&Value>) {
        match code {
            Some(Value::String(text)) => {
                if let Ok(number) = text.parse::<u16>() {
                    self.code_number = Some(number);
                } else {
                    self.names.push(text.clone());
                }
            }
            Some(Value::Number(number)) => {
                self.code_number = number.as_u64().and_then(|n| u16::try_from(n).ok());
            }
            _ => {}
        }
    }

    /// A numeric `code` of the frame that reads as an HTTP status.
    fn numeric_code(&self) -> Option<u16> {
        self.code_number.filter(|code| (400..=599).contains(code))
    }
}

/// The kind of a refusal: the `status` hint (the HTTP status seen, or a
/// numeric code of a stream error frame) refined by what the refusal says
/// itself. A known `code` or `type` decides; the message is looked at for
/// known phrases only when neither is known. Unknown means by status, and
/// unknown without a status is the provider's own trouble: tried again,
/// never taken for a key or for spent money.
fn classify(hint: Option<u16>, signals: &Signals, model: &str) -> Kind {
    let said = signals.said();
    let spent = said.map_or_else(
        || spent_words(&signals.message),
        |kind| kind == Kind::UsedUp,
    );
    match hint {
        Some(429) if spent => Kind::UsedUp,
        Some(429) => Kind::Busy,
        Some(402) => Kind::UsedUp,
        Some(401) => Kind::KeyRefused,
        // A 403 is the refused key only with an exact auth code beside it;
        // anything else refused is the caller's own.
        Some(403) if said == Some(Kind::KeyRefused) => Kind::KeyRefused,
        Some(404) => Kind::ModelUnknown,
        Some(408) => Kind::ServerTrouble,
        Some(400)
            if signals.api == ErrorApi::Anthropic
                && said.is_none()
                && signals
                    .message
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("your credit balance is too low") =>
        {
            Kind::UsedUp
        }
        Some(400 | 410 | 422) => match said {
            // Neither a key nor money is refused with these statuses.
            Some(Kind::KeyRefused | Kind::UsedUp) => Kind::RequestRefused,
            Some(kind) => kind,
            None => worded(signals, model).unwrap_or(Kind::RequestRefused),
        },
        Some(400..=499) => Kind::RequestRefused,
        Some(500..=599) => Kind::ServerTrouble,
        Some(_) => Kind::Unreadable,
        None if spent => Kind::UsedUp,
        // A frame that names nothing known: the provider failed
        // mid-stream, of its own.
        None => said
            .or_else(|| worded(signals, model))
            .unwrap_or(Kind::ServerTrouble),
    }
}

/// The kind the words of the message say, for a refusal without a known
/// code: a context that is too long, a missing model, refused content.
fn worded(signals: &Signals, model: &str) -> Option<Kind> {
    if context_phrases(&signals.message) {
        Some(Kind::ContextTooLong)
    } else if missing_look(signals, model) {
        Some(Kind::ModelUnknown)
    } else if content_phrases(&signals.message) {
        Some(Kind::ContentRefused)
    } else {
        None
    }
}

/// Whether the message says the conversation is past the model's maximum
/// context length, looked at case-blind: the providers' own phrases,
/// including Anthropic's ("prompt is too long") and Gemini's ("exceeds
/// the maximum number of tokens").
fn context_phrases(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "context length",
        "context_length",
        "maximum context",
        "too many tokens",
        "token limit",
        "context window",
        "contextwindow",
        "prompt is too long",
        "prompt too long",
        "input token count",
        "exceeds the maximum number of tokens",
        "exceeds the context window",
        "context window exceeded",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// Whether the message says the content was refused: a known phrase in it.
fn content_phrases(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "content policy",
        "content filter",
        "content moderation",
        "policy violation",
        "violates policy",
        "flagged",
        "harmful",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// Whether the refusal says that `model`, the one this entry asked for, is
/// not there, in its message. A context that is too long, a parameter or a
/// content the provider refuses stays the caller's, also when the text names
/// the model.
fn missing_look(signals: &Signals, model: &str) -> bool {
    // A body that is only the code, in plain text.
    if !signals.message.contains(char::is_whitespace)
        && exact_kind(signals.api, signals.message.trim()) == Some(Kind::ModelUnknown)
    {
        return true;
    }
    match signals.param.as_deref() {
        Some("model") => missing_words(&signals.message),
        Some(param) if !param.is_empty() => false,
        _ => message_says_missing(&signals.message, model),
    }
}

/// The words of a message that is text, or a list of problems with a text each.
/// What a problem quotes from the request (`input`, `ctx`) is left out.
fn words(value: &Value, depth: u8) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Array(list) if depth < 3 => {
            let all: Vec<String> = list
                .iter()
                .filter_map(|one| words(one, depth + 1))
                .collect();
            (!all.is_empty()).then(|| all.join("; "))
        }
        Value::Object(fields) if depth < 3 => ["message", "msg", "detail"]
            .iter()
            .find_map(|name| words(fields.get(*name)?, depth + 1)),
        _ => None,
    }
}

/// Ways to say that something is not there, longest first.
const MISSING: [&[&str]; 19] = [
    &["not", "a", "valid"],
    &["does", "not", "exist"],
    &["do", "not", "exist"],
    &["doesn't", "exist"],
    &["could", "not", "be", "found"],
    &["not", "valid"],
    &["not", "found"],
    &["not", "supported"],
    &["not", "available"],
    &["no", "such"],
    &["no", "longer"],
    &["invalid"],
    &["unknown"],
    &["unsupported"],
    &["unavailable"],
    &["decommissioned"],
    &["deprecated"],
    &["retired"],
    &["discontinued"],
];

/// Words about the request. Where one stands between the model and what is
/// missing, or right after it, the model is not what is missing.
const REQUEST: [&str; 28] = [
    "parameter",
    "parameters",
    "param",
    "value",
    "values",
    "field",
    "temperature",
    "max_tokens",
    "tokens",
    "token",
    "context",
    "length",
    "tool",
    "tools",
    "tool_choice",
    "function",
    "schema",
    "image",
    "images",
    "audio",
    "input",
    "inputs",
    "content",
    "message",
    "messages",
    "prompt",
    "request",
    "response_format",
];

/// Phrases that say the account is spent. All are about billing or the
/// balance; a phrase about the rate ("rate limit", "too many requests",
/// "retry") never matches one.
const SPENT_WORDS: [&str; 5] = [
    "billing hard limit",
    "insufficient funds",
    "insufficient balance",
    "out of credits",
    "insufficient credits",
];

fn spent_words(message: &str) -> bool {
    let lower = message.to_lowercase();
    SPENT_WORDS.iter().any(|words| lower.contains(words))
}

fn missing_at(words: &[&str], at: usize) -> Option<usize> {
    MISSING
        .iter()
        .find(|phrase| words[at..].starts_with(phrase))
        .map(|phrase| phrase.len())
}

fn missing_words(message: &str) -> bool {
    clauses(message, "").iter().any(|clause| {
        let clause: Vec<&str> = clause.iter().map(String::as_str).collect();
        (0..clause.len()).any(|at| missing_at(&clause, at).is_some())
    })
}

/// Stands for the model in a clause.
const MODEL: &str = "\u{1}";

/// The message as clauses of lower-case words, the model as [`MODEL`]. A
/// quotation of several words is the person's or the provider's citation, not
/// the provider's own statement, and is left out.
fn clauses(message: &str, model: &str) -> Vec<Vec<String>> {
    let mut plain = String::with_capacity(message.len());
    for quote in ['"', '`'] {
        let source = if plain.is_empty() {
            message.to_owned()
        } else {
            std::mem::take(&mut plain)
        };
        for (at, part) in source.split(quote).enumerate() {
            if at % 2 == 0 || !part.trim().contains(char::is_whitespace) {
                plain.push_str(part);
            }
            plain.push(' ');
        }
    }
    let model = model.to_lowercase();
    let mut clauses = vec![Vec::new()];
    for raw in plain.split_whitespace() {
        let ends = raw.ends_with(['.', ';', ',', ':', '!', '?']);
        let word = raw
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
            .to_lowercase();
        if !word.is_empty() {
            let is_model = word == "model" || word == "models" || is_id(&word, &model);
            let word = if is_model { MODEL.to_owned() } else { word };
            clauses.last_mut().expect("never empty").push(word);
        }
        if ends {
            clauses.push(Vec::new());
        }
    }
    clauses
}

/// Whether a word is the model's id, with or without the maker before it and
/// the variant after it.
fn is_id(word: &str, model: &str) -> bool {
    if model.is_empty() {
        return false;
    }
    let bare = model.split(':').next().unwrap_or(model);
    [model, bare].iter().any(|id| {
        word == *id
            || word
                .strip_suffix(id)
                .is_some_and(|head| head.ends_with('/'))
            || id
                .strip_suffix(word)
                .is_some_and(|head| head.ends_with('/'))
    })
}

fn message_says_missing(message: &str, model: &str) -> bool {
    clauses(message, model).iter().any(|clause| {
        let words: Vec<&str> = clause.iter().map(String::as_str).collect();
        (0..words.len()).any(|at| {
            let Some(length) = missing_at(&words, at) else {
                return false;
            };
            let after = &words[at + length..];
            model_follows(after)
                || (!after.first().is_some_and(|next| REQUEST.contains(next))
                    && model_leads(&words[..at]))
        })
    })
}

/// `unknown model x`, `not a valid model id`: the model right after the words.
/// `invalid model parameter` is about the parameter.
fn model_follows(after: &[&str]) -> bool {
    let named = after
        .iter()
        .position(|word| !matches!(*word, "a" | "the" | "this" | "requested" | "specified"));
    named.is_some_and(|at| {
        after[at] == MODEL
            && !after[at + 1..]
                .iter()
                .find(|word| **word != MODEL)
                .is_some_and(|next| REQUEST.contains(next))
    })
}

/// `the model x has been decommissioned`: the model is what the clause is
/// about, and nothing of the request stands before the words.
fn model_leads(before: &[&str]) -> bool {
    let Some(at) = before.iter().position(|word| *word == MODEL) else {
        return false;
    };
    let about = !before[..at].iter().any(|word| {
        matches!(
            *word,
            "with" | "by" | "for" | "on" | "in" | "of" | "to" | "from"
        )
    });
    about && !before.iter().any(|word| REQUEST.contains(word))
}

#[cfg(test)]
#[path = "provider_error_tests.rs"]
mod tests;

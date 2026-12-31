mod canonical_digest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    InvalidInput,
    NotFound,
    Conflict,
    Forbidden,
    ApprovalRequired,
    LimitExceeded,
    CycleDetected,
    InvalidTransition,
    StaleEpoch,
    Unsupported,
    PluginNotReady,
    Incompatible,
    IntegrityFailure,
    IoError,
}

#[derive(Debug, Clone, Copy)]
pub enum JsonNumber {
    Signed(i64),
    Unsigned(u64),
    Float(f64),
}

impl PartialEq for JsonNumber {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Signed(a), Self::Signed(b)) => a == b,
            (Self::Unsigned(a), Self::Unsigned(b)) => a == b,
            (Self::Signed(a), Self::Unsigned(b)) | (Self::Unsigned(b), Self::Signed(a)) => {
                u64::try_from(a).is_ok_and(|u| u == b)
            }
            (Self::Float(a), Self::Float(b)) => a == b,
            _ => false,
        }
    }
}

impl JsonNumber {
    /// Canonical constructor for any signed integer: non-negative values use
    /// `Unsigned` and strictly negative values use `Signed`.
    pub fn from_i64(value: i64) -> Self {
        match u64::try_from(value) {
            Ok(unsigned) => Self::Unsigned(unsigned),
            Err(_) => Self::Signed(value),
        }
    }

    /// Canonical constructor for any non-negative integer.
    pub const fn from_u64(value: u64) -> Self {
        Self::Unsigned(value)
    }

    /// Parse a JSON number token into its canonical `JsonNumber` form.
    /// Non-negative whole integers in `0..=u64::MAX` (including `-0`) become
    /// `Unsigned`, strictly negative whole integers in `i64::MIN..=-1` become
    /// `Signed`, and fractions, exponent notation, `-0.0`, or out-of-range
    /// integers become finite `Float` values (returning `None` for non-finite
    /// values).
    pub fn parse_json_token(text: &str) -> Option<Self> {
        let is_plain_int = !text.bytes().any(|b| matches!(b, b'.' | b'e' | b'E'));
        if is_plain_int {
            if text.starts_with('-') {
                if let Ok(value) = text.parse::<i64>() {
                    return Some(Self::from_i64(value));
                }
            } else if let Ok(value) = text.parse::<u64>() {
                return Some(Self::Unsigned(value));
            }
        }
        let float = text.parse::<f64>().ok()?;
        float.is_finite().then_some(Self::Float(float))
    }

    /// Maximum exact integer representable in IEEE-754 `f64` (`2^53 - 1`).
    const MAX_SAFE_FLOAT_INT: f64 = 9_007_199_254_740_991.0;

    /// Extract a whole number from any `JsonNumber` form (`Unsigned`, `Signed`,
    /// or a finite integral `Float` such as `3.0`, `1e3`, `-0.0` within exact
    /// IEEE-754 integer precision `-2^53+1..=2^53-1`). Rejects fractions,
    /// non-finite floats, and imprecise out-of-range floats.
    pub fn as_whole_i128(self) -> Option<i128> {
        match self {
            Self::Unsigned(n) => Some(i128::from(n)),
            Self::Signed(n) => Some(i128::from(n)),
            Self::Float(f)
                if f.is_finite()
                    && f.fract() == 0.0
                    && (-Self::MAX_SAFE_FLOAT_INT..=Self::MAX_SAFE_FLOAT_INT).contains(&f) =>
            {
                Some(f as i128)
            }
            Self::Float(_) => None,
        }
    }

    /// Convert any whole number (`Unsigned`, `Signed`, or integral `Float` such
    /// as `3.0`, `1e3`, `-0.0`) into its single canonical `JsonNumber` form
    /// (`Unsigned` for `>= 0`, `Signed` for `< 0`).
    pub fn canonical_whole(self) -> Option<Self> {
        let whole = self.as_whole_i128()?;
        if let Ok(u) = u64::try_from(whole) {
            Some(Self::Unsigned(u))
        } else if let Ok(i) = i64::try_from(whole) {
            Some(Self::from_i64(i))
        } else {
            None
        }
    }

    /// Return the exact integer value if it fits in `u64`. Accepts `Unsigned`,
    /// non-negative `Signed`, and exact integral `Float` within safe precision.
    pub fn as_u64(self) -> Option<u64> {
        self.as_whole_i128().and_then(|n| u64::try_from(n).ok())
    }

    /// Return the exact integer value if it fits in `i64`. Accepts `Signed`,
    /// `Unsigned`, and exact integral `Float` within safe precision.
    pub fn as_i64(self) -> Option<i64> {
        self.as_whole_i128().and_then(|n| i64::try_from(n).ok())
    }

    /// Convert to `f64` for floating-point consumers.
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Signed(n) => n as f64,
            Self::Unsigned(n) => n as f64,
            Self::Float(f) => f,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(crate::core_error::JsonNumber),
    String(String),
    Array(Vec<crate::core_error::JsonValue>),
    Object(std::collections::BTreeMap<String, crate::core_error::JsonValue>),
}

/// Recursively rewrite every whole `JsonNumber` (`3.0`, `1e3`, `-0.0`,
/// non-negative `Signed`) into its single canonical form (`Unsigned` for
/// `>= 0`, `Signed` for `< 0`), leaving fractional or out-of-range floats
/// unchanged.
pub fn canonicalize_whole_numbers(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Number(number) => JsonValue::Number(number.canonical_whole().unwrap_or(*number)),
        JsonValue::Array(items) => {
            JsonValue::Array(items.iter().map(canonicalize_whole_numbers).collect())
        }
        JsonValue::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), canonicalize_whole_numbers(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeftonError {
    pub code: crate::core_error::ErrorCode,
    pub message: String,
    pub details: std::collections::BTreeMap<String, crate::core_error::JsonValue>,
}

pub const SCHEMA_WRITE_TOO_NEW: &str = "schema_write_too_new";

pub fn is_schema_write_refusal(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == SCHEMA_WRITE_TOO_NEW)
}

pub fn wefton_error(
    code: crate::core_error::ErrorCode,
    message: &str,
    details: &std::collections::BTreeMap<String, crate::core_error::JsonValue>,
    held: &crate::redact::HeldValueRegistry,
) -> crate::core_error::WeftonError {
    WeftonError {
        code,
        message: crate::redact::scrub_secrets(message, held),
        details: crate::redact::redact_details(details, held),
    }
}

pub fn error_code_text(code: crate::core_error::ErrorCode) -> String {
    match code {
        ErrorCode::InvalidInput => "INVALID_INPUT",
        ErrorCode::NotFound => "NOT_FOUND",
        ErrorCode::Conflict => "CONFLICT",
        ErrorCode::Forbidden => "FORBIDDEN",
        ErrorCode::ApprovalRequired => "APPROVAL_REQUIRED",
        ErrorCode::LimitExceeded => "LIMIT_EXCEEDED",
        ErrorCode::CycleDetected => "CYCLE_DETECTED",
        ErrorCode::InvalidTransition => "INVALID_TRANSITION",
        ErrorCode::StaleEpoch => "STALE_EPOCH",
        ErrorCode::Unsupported => "UNSUPPORTED",
        ErrorCode::PluginNotReady => "PLUGIN_NOT_READY",
        ErrorCode::Incompatible => "INCOMPATIBLE",
        ErrorCode::IntegrityFailure => "INTEGRITY_FAILURE",
        ErrorCode::IoError => "IO_ERROR",
    }
    .to_string()
}

pub fn canonical_body_digest(
    _body: &crate::core_error::JsonValue,
) -> Result<(Vec<u8>, String), crate::core_error::WeftonError> {
    canonical_digest::digest(_body)
}

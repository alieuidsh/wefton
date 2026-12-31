//! The one type for the cause of a failed turn.
//!
//! A turn's end has two parts: the answer (what the agent said) and the
//! ending (typed). The cause of a failure is a [`VendorFault`]: the vendor's
//! typed value when the transport knew one, else the vendor's words.
//!
//! [`VendorWords`] can be made only in the transports, and only from the
//! vendor's error channel: the error object of the protocol, or stderr of a
//! one-shot program that ended with a failure. Everything standing in the
//! task text or in the answer is taken out at that moment. Stdout, partial
//! output, the answer, a stop string and the task never become words.

use std::time::SystemTime;

use wefton_foundation::core_error::{JsonValue, WeftonError};

/// Error-details key carrying the transport-masked vendor words on a
/// transport or RPC error. The classifier reads only this key, never the
/// raw `message`, which may quote the task.
pub const VENDOR_WORDS_DETAIL_KEY: &str = "vendor_words";

/// How many bytes of masked vendor words travel with a failure.
pub const VENDOR_WORDS_MAX_BYTES: usize = 65_536;

/// Vendor error-channel text with every task and answer quote taken out.
/// Opaque: only [`VendorWords::from_vendor_channel`] masks, and only the
/// transports call it. [`VendorWords::from_transport_record`] re-wraps text
/// a transport already masked (a turn result's detail, an error record).
#[derive(Clone, PartialEq, Eq)]
pub struct VendorWords(String);

impl VendorWords {
    /// Mask the vendor's error-channel text: every non-empty phrase in
    /// `remove` (the task, the answer, instructions, secrets' holders) is
    /// cut out case-insensitively. `None` when nothing classifiable is left.
    /// Call only from the transports, only with the error channel.
    pub fn from_vendor_channel(channel: &str, remove: &[&str]) -> Option<Self> {
        let mut masked = channel.to_string();
        for phrase in remove {
            masked = mask_phrase(&masked, phrase);
        }
        let kept = bound(&masked);
        (!kept.trim().is_empty()).then(|| Self(kept.into_owned()))
    }

    /// Re-wrap text a transport already masked. No masking happens here,
    /// so pass only a turn result's failure detail or an error record's
    /// [`VENDOR_WORDS_DETAIL_KEY`], never raw vendor or agent text.
    pub fn from_transport_record(masked: &str) -> Option<Self> {
        let kept = bound(masked);
        (!kept.trim().is_empty()).then(|| Self(kept.into_owned()))
    }

    /// The masked words, for the one word table and for display.
    pub fn masked_text(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for VendorWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VendorWords")
            .field("len", &self.0.len())
            .finish()
    }
}

/// The transport's class and the vendor's display diagnostic. Text has
/// no effect on the class after it leaves the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorFault {
    /// The transport's class from a typed field or a known diagnostic line.
    pub class: Option<crate::turn_contract::FailureClass>,
    /// The vendor's masked error-channel words, if any reached the host.
    pub words: Option<VendorWords>,
}

impl VendorFault {
    /// The cause as a failed turn result carries it: the transport's typed
    /// class and its masked detail. A stored `unknown` is no typed value.
    pub fn from_turn(result: &crate::turn_contract::TurnResult) -> Self {
        Self {
            class: result
                .failure_class
                .filter(|class| *class != crate::turn_contract::FailureClass::Unknown),
            words: result
                .failure_detail
                .as_deref()
                .and_then(VendorWords::from_transport_record),
        }
    }

    /// The cause as a transport or RPC error record carries it: the typed
    /// class under `failure_class` and the transport-masked words under
    /// [`VENDOR_WORDS_DETAIL_KEY`]. The raw `message` is display only and
    /// is never read here, since it may quote the task.
    pub fn from_error_record(error: &WeftonError) -> Self {
        let class = match error.details.get("failure_class") {
            Some(JsonValue::String(name)) => crate::turn_contract::FailureClass::parse(name)
                .filter(|class| *class != crate::turn_contract::FailureClass::Unknown),
            _ => None,
        };
        let words = match error.details.get(VENDOR_WORDS_DETAIL_KEY) {
            Some(JsonValue::String(masked)) => VendorWords::from_transport_record(masked),
            _ => None,
        };
        Self { class, words }
    }
}

/// One quota window as a turn saw it: the limit it belongs to, the model
/// it binds (if the vendor named one), how used up it was, when it resets,
/// and when the turn observed it. The hold-end function keeps the newest
/// update of each window, including updates from before the turn started.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
pub struct QuotaWindowSample {
    /// The limit id (`codex` for the account slot, else the keyed id).
    pub limit_id: String,
    /// The window within the limit (`primary`, `secondary`).
    pub window: String,
    /// The model the vendor named for a side limit; `None` for the account
    /// slot, which binds every model. An empty scope is display-only and
    /// binds nothing.
    pub model_scope: Option<String>,
    /// How used up the window was, in percent.
    pub used_percent: Option<f64>,
    /// When the vendor said the window resets, if it named a time.
    pub resets_at: Option<SystemTime>,
    /// When the turn observed this update.
    pub observed_at: SystemTime,
}

/// Whether this window binds `model`: the account slot (no scope)
/// binds every model; a side limit binds only the model the vendor
/// named. An empty scope is display-only and binds nothing. The one
/// binding rule for the hold end, the exit verdict, and the hold width.
pub fn window_binds_model(window: &QuotaWindowSample, model: Option<&str>) -> bool {
    match (&window.model_scope, model) {
        (None, _) => true,
        (Some(scope), Some(model)) => !scope.is_empty() && scope.eq_ignore_ascii_case(model),
        (Some(_), None) => false,
    }
}

/// Which limit a quota refusal used up: the account pot (every model
/// waits) or one model's side limit (only that model waits). Only a
/// reading of the same limit frees the hold again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaLimit {
    Account,
    Side,
}

/// An exhausted window carries its own scope all the way to the hold key.
/// A missing reset belongs to this window alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaDeadline {
    pub limit_id: String,
    pub window: String,
    pub model_scope: Option<String>,
    pub resets_at: Option<SystemTime>,
}

impl QuotaDeadline {
    /// An unqualified refusal has no vendor window identity. This is
    /// the only scope inferred before the live query has answered.
    pub fn unqualified(&self) -> bool {
        self.limit_id.is_empty() && self.window.is_empty()
    }

    pub fn sample(self, observed_at: SystemTime) -> QuotaWindowSample {
        QuotaWindowSample {
            limit_id: self.limit_id,
            window: self.window,
            model_scope: self.model_scope,
            used_percent: Some(100.0),
            resets_at: self.resets_at,
            observed_at,
        }
    }
}

impl From<&crate::usage_records::QuotaReading> for QuotaWindowSample {
    fn from(row: &crate::usage_records::QuotaReading) -> Self {
        Self {
            limit_id: row.quota.pool.clone(),
            window: row.quota.window.clone(),
            model_scope: row.quota.model_scope.clone(),
            used_percent: if row.remaining_percent.is_some_and(|pct| pct <= 0.0) {
                Some(100.0)
            } else {
                row.used_percent
            },
            resets_at: row.reset_at_utc,
            observed_at: row.observed_at_utc,
        }
    }
}

/// Select the newest update before checking fullness, scope or reset. A
/// reading with no full binding window holds nothing. A typed refusal with
/// no such evidence gets one provisional hold until a reading names it.
pub fn quota_limits(
    windows: &[QuotaWindowSample],
    now: SystemTime,
    refused: bool,
    binds: impl Fn(&QuotaWindowSample) -> bool,
) -> Vec<QuotaDeadline> {
    let mut newest = std::collections::BTreeMap::new();
    for window in windows {
        let key = (&window.limit_id, &window.window);
        let previous = newest.entry(key).or_insert(window);
        if previous.observed_at <= window.observed_at {
            *previous = window;
        }
    }
    let mut limits: Vec<_> = newest
        .into_values()
        .filter(|w| {
            w.used_percent.is_some_and(|used| used >= 100.0)
                && w.resets_at.is_none_or(|reset| reset > now)
                && w.model_scope.as_deref() != Some("")
                && binds(w)
        })
        .map(|w| QuotaDeadline {
            limit_id: w.limit_id.clone(),
            window: w.window.clone(),
            model_scope: w.model_scope.clone(),
            resets_at: w.resets_at,
        })
        .collect();
    if refused && limits.is_empty() {
        limits.push(QuotaDeadline {
            limit_id: String::new(),
            window: String::new(),
            model_scope: None,
            resets_at: None,
        });
    }
    limits
}

fn bound(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= VENDOR_WORDS_MAX_BYTES {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut end = VENDOR_WORDS_MAX_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    std::borrow::Cow::Owned(text[..end].to_string())
}

/// Cut one phrase out of vendor text, case-insensitively (ASCII fold).
/// The one masking function; both the task and the answer pass through it.
fn mask_phrase(text: &str, phrase: &str) -> String {
    let phrase = phrase.replace("\r\n", "\n");
    if phrase.is_empty() {
        return text.to_string();
    }
    let needle: Vec<u8> = phrase.bytes().map(ascii_fold).collect();
    let bytes = text.as_bytes();
    let mut kept = String::with_capacity(text.len());
    let mut at = 0;
    while at + needle.len() <= bytes.len() {
        let same = bytes[at..at + needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(got, want)| ascii_fold(*got) == *want);
        if same {
            kept.push_str("***");
            at += needle.len();
        } else {
            let len = text[at..].chars().next().map_or(1, |c| c.len_utf8());
            kept.push_str(&text[at..at + len]);
            at += len;
        }
    }
    kept.push_str(&text[at..]);
    kept
}

fn ascii_fold(byte: u8) -> u8 {
    byte.to_ascii_lowercase()
}

#[cfg(test)]
mod vendor_words_tests {
    use super::*;

    fn sample(scope: Option<&str>, used: f64, reset_secs: Option<u64>) -> QuotaWindowSample {
        QuotaWindowSample {
            limit_id: scope.map_or_else(|| "codex".into(), str::to_owned),
            window: "primary".into(),
            model_scope: scope.map(str::to_owned),
            used_percent: Some(used),
            resets_at: reset_secs
                .and_then(|s| std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(s))),
            observed_at: std::time::UNIX_EPOCH,
        }
    }

    #[test]
    fn quota_limit_follows_the_full_window_known() {
        let now = std::time::UNIX_EPOCH;
        let reset = Some(1_900_000_000);
        let model = "gpt-5.6-terra";
        let limits = |windows: &[QuotaWindowSample], refused| {
            quota_limits(windows, now, refused, |w| {
                window_binds_model(w, Some(model))
            })
        };
        let mut windows = vec![
            sample(None, 100.0, reset),
            sample(Some(model), 100.0, None),
            sample(Some("gpt-5.6-mini"), 100.0, reset),
            sample(Some(""), 100.0, reset),
        ];
        let full = limits(&windows, true);
        assert_eq!(full.len(), 2);
        assert_eq!(full[0].model_scope, None);
        assert!(full[0].resets_at.is_some());
        assert_eq!(full[1].model_scope.as_deref(), Some(model));
        assert_eq!(full[1].resets_at, None);
        windows.push(sample(None, 10.0, reset));
        assert_eq!(limits(&windows, true), full[1..]);
        windows.push(sample(Some(model), 60.0, reset));
        assert!(limits(&windows, false).is_empty());
        for input in [&windows[..], &[]] {
            let fallback = limits(input, true);
            assert_eq!(fallback.len(), 1);
            assert_eq!(fallback[0].model_scope, None);
            assert_eq!(fallback[0].resets_at, None);
        }
        assert!(window_binds_model(
            &sample(None, 100.0, reset),
            Some("gpt-5.6-terra")
        ));
        assert!(!window_binds_model(
            &sample(Some("gpt-5.6-mini"), 100.0, reset),
            Some("gpt-5.6-terra")
        ));
    }

    #[test]
    fn task_quotes_mask_case_insensitively() {
        let task = "do the thing";
        let echo = format!("cannot do: {task}");
        assert_eq!(
            VendorWords::from_vendor_channel(&echo, &[task])
                .as_ref()
                .map(VendorWords::masked_text),
            Some("cannot do: ***")
        );
        assert_eq!(
            VendorWords::from_vendor_channel("boom", &[task])
                .as_ref()
                .map(VendorWords::masked_text),
            Some("boom")
        );
        assert_eq!(
            VendorWords::from_vendor_channel(&echo, &[""])
                .as_ref()
                .map(VendorWords::masked_text),
            Some(echo.as_str())
        );
        assert_eq!(
            VendorWords::from_vendor_channel(&echo, &[])
                .as_ref()
                .map(VendorWords::masked_text),
            Some(echo.as_str())
        );
    }

    #[test]
    fn mask_folds_line_endings_and_case() {
        assert_eq!(
            VendorWords::from_vendor_channel("said: hi\nthere", &["hi\r\nthere"])
                .as_ref()
                .map(VendorWords::masked_text),
            Some("said: ***")
        );
        assert_eq!(
            VendorWords::from_vendor_channel(
                "界xx usage LIMIT reached yy界",
                &["usage limit reached"]
            )
            .as_ref()
            .map(VendorWords::masked_text),
            Some("界xx *** yy界")
        );
    }

    #[test]
    fn blank_channel_is_no_words() {
        assert!(VendorWords::from_vendor_channel("", &["task"]).is_none());
        assert!(VendorWords::from_vendor_channel("   ", &[]).is_none());
        assert!(VendorWords::from_transport_record("").is_none());
    }

    #[test]
    fn long_channel_bounds_on_a_character() {
        let text = "é".repeat(VENDOR_WORDS_MAX_BYTES + 8);
        let words = VendorWords::from_vendor_channel(&text, &[]).expect("words");
        assert!(words.masked_text().len() <= VENDOR_WORDS_MAX_BYTES);
        assert!(words.masked_text().chars().all(|c| c == 'é'));
    }

    #[test]
    fn fault_from_turn_filters_unknown_and_rewraps_detail() {
        let mut result = crate::turn_contract::TurnResult {
            ok: false,
            status: crate::turn_contract::TurnStatus::Failed,
            reply: None,
            reason: None,
            failure_class: Some(crate::turn_contract::FailureClass::Unknown),
            failure_detail: Some("usage limit reached".into()),
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            turn_id: "t".into(),
            runtime_session_id: "r".into(),
            request_message_ids: Vec::new(),
            addressed_message_ids: Vec::new(),
            duration_ms: 0,
            exit_code: None,
            os_error_code: None,
            cleanup: crate::turn_contract::CleanupStatus::VerifiedStopped,
            usage: None,
            refusals: Vec::new(),
        };
        let fault = VendorFault::from_turn(&result);
        assert_eq!(fault.class, None);
        assert_eq!(
            fault.words.as_ref().map(VendorWords::masked_text),
            Some("usage limit reached")
        );
        result.failure_class = Some(crate::turn_contract::FailureClass::QuotaExhausted);
        result.failure_detail = None;
        let fault = VendorFault::from_turn(&result);
        assert_eq!(
            fault.class,
            Some(crate::turn_contract::FailureClass::QuotaExhausted)
        );
        assert!(fault.words.is_none());
    }

    #[test]
    fn fault_from_error_record_ignores_the_raw_message() {
        let error = WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "agent returned an error".into(),
            details: [
                (
                    "message".into(),
                    JsonValue::String("usage limit reached".into()),
                ),
                (
                    VENDOR_WORDS_DETAIL_KEY.into(),
                    JsonValue::String("***".into()),
                ),
            ]
            .into_iter()
            .collect(),
        };
        let fault = VendorFault::from_error_record(&error);
        assert_eq!(fault.class, None);
        assert_eq!(
            fault.words.as_ref().map(VendorWords::masked_text),
            Some("***")
        );
    }
}

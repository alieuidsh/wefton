#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnTimeouts {
    pub idle_ms: u64,
    pub tool_ms: u64,
    pub total_ms: u64,
    pub first_event_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnDeadline {
    pub expires_at: std::time::Instant,
    pub cleanup_budget: std::time::Duration,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TurnRequest {
    pub project_id: String,
    pub agent_id: String,
    pub message_id: String,
    pub turn_id: String,
    pub runtime_session_id: String,
    pub context_policy: crate::proto_vocab::ContextPolicy,
    pub effort: Option<String>,
    pub text: String,
    pub prompt_member_ids: Vec<String>,
    pub timeouts: crate::turn_contract::TurnTimeouts,
    pub deadline: crate::turn_contract::TurnDeadline,
    pub cancellation_ref: String,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum TurnStatus {
    Completed,
    Failed,
    TimedOut,
    Cancelled,
}

#[derive(Clone, PartialEq)]
pub enum TurnEventKind {
    Started,
    Text {
        text: String,
    },
    ToolStart {
        activity_id: String,
    },
    ToolEnd {
        activity_id: String,
    },
    Progress {
        detail: wefton_foundation::core_error::JsonValue,
    },
    Completed {
        reply: String,
    },
    Failed {
        reason: String,
    },
    PermissionRequest {
        request_id: String,
        requested_roots: Vec<String>,
    },
}

impl std::fmt::Debug for TurnEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Started => f.write_str("Started"),
            Self::Text { .. } => f
                .debug_struct("Text")
                .field("text", &format_args!("<redacted>"))
                .finish(),
            Self::ToolStart { activity_id } => f
                .debug_struct("ToolStart")
                .field("activity_id", activity_id)
                .finish(),
            Self::ToolEnd { activity_id } => f
                .debug_struct("ToolEnd")
                .field("activity_id", activity_id)
                .finish(),
            Self::Progress { .. } => f
                .debug_struct("Progress")
                .field("detail", &format_args!("<redacted>"))
                .finish(),
            Self::Completed { .. } => f
                .debug_struct("Completed")
                .field("reply", &format_args!("<redacted>"))
                .finish(),
            Self::Failed { .. } => f
                .debug_struct("Failed")
                .field("reason", &format_args!("<redacted>"))
                .finish(),
            Self::PermissionRequest { request_id, .. } => f
                .debug_struct("PermissionRequest")
                .field("request_id", request_id)
                .field("requested_roots", &format_args!("<redacted>"))
                .finish(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct TurnEvent {
    pub turn_id: String,
    pub runtime_session_id: String,
    pub request_message_ids: Vec<String>,
    pub observed_at: std::time::SystemTime,
    pub event: crate::turn_contract::TurnEventKind,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum CleanupStatus {
    VerifiedStopped,
    CleanupUnconfirmed,
}

/// What one provider really served in a turn: its model, how many
/// requests went to it, and the tokens they reported. Entries appear in
/// the order each provider first served. Empty when the reporter cannot
/// attribute per provider (never fabricated).
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnProviderUsage {
    pub provider: String,
    pub model: String,
    /// The local day its requests were booked on, as a day number; a turn
    /// that runs over midnight has a line for each.
    pub day: Option<u64>,
    pub requests: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    /// How many of these tokens are an estimate, not a provider's report.
    pub estimated: u64,
    /// The cost the provider itself reported, in billionths of its unit.
    pub cost: Option<u64>,
}

/// A turn on an API route ended because the day's tokens were used up: the
/// task waits for the day to turn or for a higher limit.
pub const API_ROUTE_DAY_LIMIT: &str = "api_route_day_limit";
/// A turn on an API route ended at the limit of one turn, which follows this
/// prefix: the task waits for a higher limit.
pub const API_ROUTE_TURN_LIMIT: &str = "api_route_turn_limit:";
/// Before one of these reasons: the program had already got an answer in the
/// turn, so what it did must not be done again.
pub const API_ROUTE_BEGAN: &str = "api_route_began:";
const API_ROUTE_BUSY: &str = "api_route_busy:";

/// A turn on an API route ended because no entry could serve and at least one
/// only waits for its rate limit: the task waits and goes on by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteBusy {
    /// Seconds until the first entry whose provider named a time.
    pub named: Option<u64>,
    /// An entry waits whose provider named none.
    pub unnamed: bool,
    /// What the other entries failed with; empty when all of them only wait.
    pub others: String,
    /// The same, in Traditional Chinese, for the leader's own line.
    pub others_zh: String,
}

impl RouteBusy {
    /// As the reason of a turn, read back by [`RouteBusy::of_reason`]. The
    /// English text carries its byte length: both texts may hold any
    /// characters, so no separator could tell them apart.
    pub fn reason(&self) -> String {
        let named = self
            .named
            .map_or_else(|| "-".to_owned(), |secs| secs.to_string());
        let unnamed = u8::from(self.unnamed);
        format!(
            "{API_ROUTE_BUSY}{named}:{unnamed}:{}:{}{}",
            self.others.len(),
            self.others,
            self.others_zh
        )
    }

    pub fn of_reason(reason: &str) -> Option<Self> {
        let mut parts = reason.strip_prefix(API_ROUTE_BUSY)?.splitn(3, ':');
        let named = match parts.next()? {
            "-" => None,
            secs => Some(secs.parse().ok()?),
        };
        let unnamed = parts.next()? == "1";
        let (len, both) = parts.next()?.split_once(':')?;
        let len: usize = len.parse().ok()?;
        let others = both.get(..len)?.to_owned();
        let others_zh = both.get(len..)?.to_owned();
        Some(Self {
            named,
            unnamed,
            others,
            others_zh,
        })
    }
}

/// Per-turn token usage the runtime reported with its own turn-end
/// data, if any. `None` on [`TurnResult`] means the runtime reported no
/// per-turn counters (the run record then keeps nulls with an explicit
/// unknown reason, never 0). Counters are the turn's own values, never a
/// running total and never derived from allowance percentages.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TurnUsage {
    pub counters: crate::usage_records::TokenCounters,
    pub source: String,
    pub model: Option<String>,
    pub providers: Vec<TurnProviderUsage>,
    #[serde(default)]
    pub reasoning_count: Option<u64>,
    #[serde(default)]
    pub requests: Option<u64>,
}

/// One action the turn refused: vendor data, sanitized at the
/// transport boundary to one quoted line each (see
/// [`crate::directive_lines::vendor_data_line`]). `reason` is the
/// transport's stable reason name for a bare request.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TurnRefusal {
    pub kind: String,
    pub title: String,
    pub reason: String,
}

/// The kind of a failed turn, from the vendor's own field (a typed
/// error code, a status name, a JSON-RPC code), never guessed from
/// words. Each transport sets it where it knows it; readers use it
/// first and read words only when it is empty.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    ContainerNameInUse,
    PermissionDenied,
    AuthFailed,
    ModelNotFound,
    BadRequest,
    RateLimited,
    Overloaded,
    ProviderError,
    CliOutdated,
    QuotaExhausted,
    WorktreeMissing,
    Unknown,
}

impl FailureClass {
    pub fn name(self) -> &'static str {
        match self {
            Self::ContainerNameInUse => "container_name_in_use",
            Self::PermissionDenied => "permission_denied",
            Self::AuthFailed => "auth_failed",
            Self::ModelNotFound => "model_not_found",
            Self::BadRequest => "bad_request",
            Self::RateLimited => "rate_limited",
            Self::Overloaded => "overloaded",
            Self::ProviderError => "provider_error",
            Self::CliOutdated => "cli_outdated",
            Self::QuotaExhausted => "quota_exhausted",
            Self::WorktreeMissing => "worktree_missing",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "container_name_in_use" => Some(Self::ContainerNameInUse),
            "permission_denied" => Some(Self::PermissionDenied),
            "auth_failed" => Some(Self::AuthFailed),
            "model_not_found" => Some(Self::ModelNotFound),
            "bad_request" => Some(Self::BadRequest),
            "rate_limited" => Some(Self::RateLimited),
            "overloaded" => Some(Self::Overloaded),
            "provider_error" => Some(Self::ProviderError),
            "cli_outdated" => Some(Self::CliOutdated),
            "quota_exhausted" => Some(Self::QuotaExhausted),
            "worktree_missing" => Some(Self::WorktreeMissing),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
pub struct TurnResult {
    pub ok: bool,
    pub status: crate::turn_contract::TurnStatus,
    pub reply: Option<String>,
    pub reason: Option<String>,
    /// The typed failure kind the transport knew (see
    /// [`FailureClass`]). `None` when the transport only has words.
    pub failure_class: Option<FailureClass>,
    /// The vendor's error channel (a bounded, scrubbed stderr tail),
    /// kept apart from [`TurnResult::reason`] so word readers never
    /// see a text that can quote the task.
    pub failure_detail: Option<String>,
    /// Milliseconds until the vendor lifts a rate limit, from a typed
    /// field or header only, never from words. `None` when the turn
    /// carried no typed value.
    pub failure_retry_after_ms: Option<u64>,
    /// Every quota window the turn observed (account and by limit id),
    /// oldest first; the hold-end function keeps the newest update of
    /// each. Empty when the runtime reports no windows.
    pub quota_windows: Vec<crate::vendor_fault::QuotaWindowSample>,
    pub turn_id: String,
    pub runtime_session_id: String,
    pub request_message_ids: Vec<String>,
    pub addressed_message_ids: Vec<String>,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub os_error_code: Option<String>,
    pub cleanup: crate::turn_contract::CleanupStatus,
    pub usage: Option<crate::turn_contract::TurnUsage>,
    /// Every action refused during the turn, on every end of it
    /// (answered, failed, cancelled, transport error). The leader
    /// text is rendered from these fields where it is shown; the
    /// agent's reply stays exactly what the agent wrote.
    pub refusals: Vec<TurnRefusal>,
}

impl TurnResult {
    /// Removes secrets from the text a coding tool returned, before it is
    /// saved or shown.
    pub fn redact(&mut self) {
        scrub_option(&mut self.reply);
        scrub_option(&mut self.reason);
        scrub_option(&mut self.failure_detail);
        for refusal in &mut self.refusals {
            scrub(&mut refusal.kind);
            scrub(&mut refusal.title);
            scrub(&mut refusal.reason);
        }
    }
}

/// How many refused actions the leader text names before the count.
pub fn refusals_shown() -> usize {
    5
}

fn refused_action(refusal: &TurnRefusal) -> String {
    if refusal.kind.is_empty() && refusal.title.is_empty() {
        format!("a permission request ({})", refusal.reason)
    } else if refusal.title.is_empty() {
        format!("{} action", refusal.kind)
    } else if refusal.kind.is_empty() {
        format!("'{}'", refusal.title)
    } else {
        format!("{} '{}'", refusal.kind, refusal.title)
    }
}

/// Error-details key carrying a turn's refusals when the turn ends
/// in a transport or RPC error (where there is no result to carry
/// them): an array of `{kind, title, reason}` objects, rendered
/// where shown like the result's fields.
pub const REFUSALS_DETAIL_KEY: &str = "refusals";

/// The refusals as an error-details value.
pub fn refusals_detail_value(refusals: &[TurnRefusal]) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::JsonValue;
    JsonValue::Array(
        refusals
            .iter()
            .map(|refusal| {
                JsonValue::Object(
                    [
                        ("kind".to_string(), JsonValue::String(refusal.kind.clone())),
                        (
                            "title".to_string(),
                            JsonValue::String(refusal.title.clone()),
                        ),
                        (
                            "reason".to_string(),
                            JsonValue::String(refusal.reason.clone()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )
            })
            .collect(),
    )
}

/// The refusals back from an error-details value; anything
/// malformed reads as no refusal rather than failing the notice.
pub fn refusals_from_detail(
    value: Option<&wefton_foundation::core_error::JsonValue>,
) -> Vec<TurnRefusal> {
    use wefton_foundation::core_error::JsonValue;
    let Some(JsonValue::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let JsonValue::Object(fields) = item else {
                return None;
            };
            let text = |key: &str| match fields.get(key) {
                Some(JsonValue::String(text)) => text.clone(),
                _ => String::new(),
            };
            Some(TurnRefusal {
                kind: text("kind"),
                title: text("title"),
                reason: text("reason"),
            })
        })
        .collect()
}

/// How a turn ended. Matched exhaustively, never with a catch-all:
/// every end of a turn tells its refusals the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEndKind {
    Answered,
    Cancelled,
    Failed,
    TimedOut,
    TransportError,
}

/// How many characters of one refused action the sentence shows.
pub fn refusal_shown_chars() -> usize {
    80
}

/// The command that shows the turn's full record, including the
/// refused actions the short sentence could not name.
pub fn refusals_inspect_command(project: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
        .flag("project", project)
        .arg("--json")
        .to_string()
}

/// The one sentence about a turn's refusals: `None` when the turn
/// refused nothing, otherwise the short bilingual sentence every
/// notice of an ended turn carries (the terminal notice, the limit
/// notice, the answered turn's own note). At most five actions are
/// named, each at most 80 characters; the rest are a count plus the
/// command that shows them, so the partial reply keeps its room.
/// The kind and title are sanitized one-line data and always render
/// after the fixed `permission_refused: ` prefix, never at the
/// beginning of a line, so no line of them can be read as a
/// directive.
pub fn refusals_notice_sentence(
    kind: TurnEndKind,
    refusals: &[TurnRefusal],
    project: &str,
) -> Option<String> {
    if refusals.is_empty() {
        return None;
    }
    let answered = match kind {
        TurnEndKind::Answered => true,
        TurnEndKind::Cancelled => false,
        TurnEndKind::Failed => false,
        TurnEndKind::TimedOut => false,
        TurnEndKind::TransportError => false,
    };
    let mut shown: Vec<String> = refusals
        .iter()
        .take(refusals_shown())
        .map(refused_action_shown)
        .collect();
    if refusals.len() > shown.len() {
        shown.push(format!(
            "and {} more: {}",
            refusals.len() - shown.len(),
            refusals_inspect_command(project)
        ));
    }
    let count = refusals.len();
    let actions = if count == 1 { "action" } else { "actions" };
    let list = shown.join(", ");
    Some(if answered {
        format!(
            "permission_refused: the turn refused {count} {actions}: {list}. The agent answered despite the refusals. / 本回合拒絕了 {count} 個動作：{list}。代理雖遇拒絕仍作答。"
        )
    } else {
        format!(
            "permission_refused: the turn refused {count} {actions}: {list}. The agent did not answer. Re-run the worker with --write, keep paths under the session work dir, or send another brief. / 本回合拒絕了 {count} 個動作：{list}。代理未作答。請用 --write 重跑工作者、路徑限於工作目錄下，或另送簡報。"
        )
    })
}

/// One refused action as the sentence shows it: at most 80
/// characters, cut on a character boundary.
fn refused_action_shown(refusal: &TurnRefusal) -> String {
    cut_chars(&refused_action(refusal), refusal_shown_chars())
}

fn cut_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{kept}…")
}

impl TurnEvent {
    /// The same for one event of a running turn.
    pub fn redact(&mut self) {
        match &mut self.event {
            TurnEventKind::Text { text } => scrub(text),
            TurnEventKind::Progress { detail, .. } => {
                let held = wefton_foundation::redact::held_value_registry();
                *detail = wefton_foundation::redact::scrub_log_event(detail, &held);
            }
            TurnEventKind::Completed { reply, .. } => scrub(reply),
            TurnEventKind::Failed { reason, .. } => scrub(reason),
            _ => {}
        }
    }
}

fn scrub(text: &mut String) {
    let held = wefton_foundation::redact::held_value_registry();
    *text = wefton_foundation::redact::scrub_secrets(text, &held);
}

fn scrub_option(text: &mut Option<String>) {
    if let Some(text) = text {
        scrub(text);
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CancellationReason {
    pub reason: String,
}

impl std::fmt::Debug for CancellationReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationReason")
            .field("reason", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancellationRequest {
    pub caller: Option<String>,
    pub turn_id: String,
    pub revision: u64,
    pub reason: crate::turn_contract::CancellationReason,
    pub deadline: crate::turn_contract::TurnDeadline,
}

pub trait CancellationState {
    fn is_cancelled(&self) -> bool;
    fn cancellation(&self) -> Option<crate::turn_contract::CancellationRequest>;
}

#[derive(Clone, PartialEq, Eq)]
pub struct CloseRequest {
    pub runtime_session_id: String,
    pub mode: crate::platform_tree_records::TreeCloseMode,
    pub deadline: crate::turn_contract::TurnDeadline,
}

#[derive(Clone, PartialEq, Eq)]
pub struct CloseResult {
    pub runtime_session_id: String,
    pub cleanup: crate::turn_contract::CleanupStatus,
    pub reason: Option<String>,
}

pub fn default_turn_timeouts() -> crate::turn_contract::TurnTimeouts {
    crate::turn_contract::TurnTimeouts {
        idle_ms: 600000,
        tool_ms: 3600000,
        total_ms: 21600000,
        first_event_ms: 120000,
    }
}

impl std::fmt::Debug for TurnRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnRequest")
            .field("message_id", &self.message_id)
            .field("turn_id", &self.turn_id)
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("context_policy", &self.context_policy)
            .field("text", &format_args!("<redacted>"))
            .field("prompt_member_ids", &self.prompt_member_ids)
            .field("timeouts", &self.timeouts)
            .field("deadline", &self.deadline)
            .field("cancellation_ref", &self.cancellation_ref)
            .finish()
    }
}

impl std::fmt::Debug for TurnEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnEvent")
            .field("turn_id", &self.turn_id)
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("request_message_ids", &self.request_message_ids)
            .field("observed_at", &self.observed_at)
            .field("event", &format_args!("<redacted>"))
            .finish()
    }
}

impl std::fmt::Debug for TurnResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnResult")
            .field("ok", &self.ok)
            .field("status", &self.status)
            .field("reply", &format_args!("<redacted>"))
            .field("reason", &format_args!("<redacted>"))
            .field("failure_class", &self.failure_class)
            .field("failure_detail", &format_args!("<redacted>"))
            .field("failure_retry_after_ms", &self.failure_retry_after_ms)
            .field("quota_windows", &self.quota_windows)
            .field("turn_id", &self.turn_id)
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("request_message_ids", &self.request_message_ids)
            .field("addressed_message_ids", &self.addressed_message_ids)
            .field("duration_ms", &self.duration_ms)
            .field("exit_code", &self.exit_code)
            .field("os_error_code", &self.os_error_code)
            .field("cleanup", &self.cleanup)
            .field("usage", &self.usage)
            .field("refusals", &format_args!("{} refused", self.refusals.len()))
            .finish()
    }
}

impl std::fmt::Debug for CloseRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloseRequest")
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("mode", &self.mode)
            .field("deadline", &self.deadline)
            .finish()
    }
}

impl std::fmt::Debug for CloseResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloseResult")
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("cleanup", &self.cleanup)
            .field("reason", &format_args!("<redacted>"))
            .finish()
    }
}

#[cfg(test)]
mod refusals_tests {
    use super::*;

    fn refusal() -> TurnRefusal {
        TurnRefusal {
            kind: "edit".into(),
            title: "Create".into(),
            reason: "DeniedKind".into(),
        }
    }

    #[test]
    fn leader_text_names_five_then_the_number() {
        let one =
            refusals_notice_sentence(TurnEndKind::Failed, std::slice::from_ref(&refusal()), "p")
                .expect("one refusal is told");
        assert!(one.contains("permission_refused: "), "{one}");
        assert!(one.contains("refused 1 action"), "{one}");
        assert!(one.contains("edit 'Create'"), "{one}");
        let many: Vec<TurnRefusal> = (0..7)
            .map(|n| TurnRefusal {
                kind: format!("kind-{n}"),
                title: format!("title-{n}"),
                reason: "DeniedKind".into(),
            })
            .collect();
        let shown = refusals_notice_sentence(TurnEndKind::Failed, &many, "p")
            .expect("seven refusals are told");
        assert!(shown.contains("refused 7 actions"), "{shown}");
        assert!(
            shown.contains("and 2 more: wefton runner status --project p --json"),
            "{shown}"
        );
        assert!(!shown.contains("kind-5"), "{shown}");
    }

    #[test]
    fn every_end_tells_its_refusals_or_nothing() {
        // The table over the kinds of end: an answered turn says it
        // answered despite the refusals, every other end says it did
        // not answer; no refusal means no sentence on every end.
        let one = refusal();
        let refusals = std::slice::from_ref(&one);
        for (kind, answered) in [
            (TurnEndKind::Answered, true),
            (TurnEndKind::Cancelled, false),
            (TurnEndKind::Failed, false),
            (TurnEndKind::TimedOut, false),
            (TurnEndKind::TransportError, false),
        ] {
            let shown = refusals_notice_sentence(kind, refusals, "p")
                .unwrap_or_else(|| panic!("{kind:?} tells its refusal"));
            assert!(shown.contains("permission_refused: "), "{kind:?}: {shown}");
            assert!(shown.contains("refused 1 action"), "{kind:?}: {shown}");
            assert_eq!(
                shown.contains("answered despite the refusals"),
                answered,
                "{kind:?}: {shown}"
            );
            assert_eq!(
                shown.contains("did not answer"),
                !answered,
                "{kind:?}: {shown}"
            );
            assert!(
                refusals_notice_sentence(kind, &[], "p").is_none(),
                "{kind:?} with no refusal has no sentence"
            );
        }
    }

    #[test]
    fn long_multibyte_names_are_cut_to_eighty_characters() {
        // Five emoji kinds and five Chinese titles at the 120-character
        // transport bound: each shown action fits in 80 characters, the
        // cut falls on a character, and the sentence stays small.
        let emoji_kind: String = "😀".repeat(120);
        let chinese_title: String = "中".repeat(120);
        let many: Vec<TurnRefusal> = (0..7)
            .map(|_| TurnRefusal {
                kind: emoji_kind.clone(),
                title: chinese_title.clone(),
                reason: "DeniedKind".into(),
            })
            .collect();
        let shown = refusals_notice_sentence(TurnEndKind::Cancelled, &many, "p")
            .expect("multibyte refusals are told");
        assert!(shown.contains("refused 7 actions"), "{shown:?}");
        assert!(
            shown.contains("and 2 more: wefton runner status --project p --json"),
            "{shown:?}"
        );
        // Each named action: 79 kept characters plus the cut mark.
        let cut_emoji: String = "😀".repeat(79) + "…";
        assert!(shown.contains(&cut_emoji), "{shown:?}");
        assert!(
            !shown.contains(&"😀".repeat(80)),
            "no uncut 120-emoji name is shown: {shown:?}"
        );
        assert!(
            shown.len() < 4096,
            "seven maximal refusals stay short: {} bytes",
            shown.len()
        );
    }

    #[test]
    fn refusals_survive_the_error_details_round_trip() {
        let refusals = vec![refusal()];
        let value = refusals_detail_value(&refusals);
        assert_eq!(refusals_from_detail(Some(&value)), refusals);
        assert!(refusals_from_detail(None).is_empty());
        assert!(
            refusals_from_detail(Some(&wefton_foundation::core_error::JsonValue::String(
                "nope".into()
            )))
            .is_empty()
        );
    }
}

//! The live-provider routing trial: the `live_trial_with_real_keys` test
//! below (test builds only). Run it through
//! `scripts/provider-live-trial.sh` with real keys; this file only ever
//! sees the NAME of each key's environment variable, reads the value
//! itself, and never prints or stores a value. The stub proof in the
//! routing acceptance tests drives the same cases against stub providers.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wefton::app_entry::turn_relay::{StoredDay, StoredHealth, TurnRelay};
use wefton::test_seams::open_trial_route;

/// The providers in table order, with the NAME of each key's variable.
/// Values are read from the environment and never leave this process
/// except toward their own provider.
const PROVIDERS: [(&str, &str); 4] = [
    ("openrouter", "OPENROUTER_API_KEY"),
    ("nim", "NIM_API_KEY"),
    ("groq", "GROQ_API_KEY"),
    ("gemini", "GEMINI_API_KEY"),
];

/// At most this many requests per provider, counted as an upper bound:
/// one relay request counts against every entry's provider.
const REQUEST_CAP: usize = 20;
const TURN_TOKENS: u64 = 100_000;
const DAY_TOKENS: u64 = 1_000_000;

/// Parsed command line: key environment NAMEs and stub base urls.
/// Stub urls only exist with `--allow-stub-urls`, loopback http only.
pub(crate) struct LiveConfig {
    key_names: HashMap<String, String>,
    stub_urls: HashMap<String, String>,
    /// Requests a provider may get in this run, where it is not the most.
    caps: HashMap<String, usize>,
    /// The one case to run, beside the lists and the counts.
    only: Option<String>,
}

impl LiveConfig {
    pub(crate) fn key_env(&self, provider: &str) -> String {
        if let Some(name) = self.key_names.get(provider) {
            return name.clone();
        }
        PROVIDERS
            .iter()
            .find(|(id, _)| *id == provider)
            .map(|(_, name)| name.to_string())
            .unwrap_or_default()
    }

    pub(crate) fn stub_base_url(&self, provider: &str) -> Option<String> {
        self.stub_urls.get(provider).cloned()
    }
}

fn known_provider(provider: &str) -> bool {
    PROVIDERS.iter().any(|(id, _)| *id == provider)
}

/// Whether a stub base url is plain http to this machine. The url type of the
/// client decides what the host is, never a search in the text: what it would
/// call is what is checked.
fn is_loopback_stub_url(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

fn flag_value(
    flag: &str,
    inline: Option<&str>,
    args: &[String],
    index: &mut usize,
) -> Result<String, String> {
    if let Some(inline) = inline {
        return Ok(inline.to_string());
    }
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

pub(crate) fn parse_live_args(args: impl Iterator<Item = String>) -> Result<LiveConfig, String> {
    let args: Vec<String> = args.collect();
    let mut key_names = HashMap::new();
    let mut stub_urls = HashMap::new();
    let mut caps = HashMap::new();
    let mut only = None;
    let mut allow_stubs = false;
    let mut stub_csv: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let (flag, inline) = match args[index].split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (args[index].as_str(), None),
        };
        match flag {
            "--allow-stub-urls" => {
                if inline.is_some() {
                    return Err("--allow-stub-urls takes no value".to_string());
                }
                allow_stubs = true;
            }
            "--key-env" => {
                let value = flag_value(flag, inline, &args, &mut index)?;
                let (provider, name) = value
                    .split_once('=')
                    .ok_or("--key-env needs PROVIDER=NAME")?;
                if !known_provider(provider) {
                    return Err(format!("unknown provider {provider}"));
                }
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(format!("bad environment name {name}"));
                }
                key_names.insert(provider.to_string(), name.to_string());
            }
            "--cap" => {
                let value = flag_value(flag, inline, &args, &mut index)?;
                let (provider, most) = value.split_once('=').ok_or("--cap needs PROVIDER=N")?;
                if !known_provider(provider) {
                    return Err(format!("unknown provider {provider}"));
                }
                let most = most.parse().ok().filter(|most| *most <= REQUEST_CAP);
                let most = most.ok_or(format!("--cap takes 0 to {REQUEST_CAP}"))?;
                caps.insert(provider.to_string(), most);
            }
            "--only" => {
                let case = flag_value(flag, inline, &args, &mut index)?;
                if case != ALONE && !CASES.iter().any(|(name, _)| *name == case) {
                    return Err(format!("unknown case {case}"));
                }
                only = Some(case);
            }
            "--stub-base-urls" => {
                stub_csv = Some(flag_value(flag, inline, &args, &mut index)?);
            }
            other => return Err(format!("unknown flag {other}")),
        }
        index += 1;
    }
    if stub_csv.is_some() && !allow_stubs {
        return Err("--stub-base-urls needs --allow-stub-urls".to_string());
    }
    if let Some(csv) = stub_csv {
        for pair in csv.split(',') {
            let (provider, url) = pair.split_once('=').ok_or("bad --stub-base-urls entry")?;
            if !known_provider(provider) {
                return Err(format!("unknown provider {provider}"));
            }
            if !is_loopback_stub_url(url) {
                return Err(format!("stub url for {provider} is not loopback http"));
            }
            stub_urls.insert(provider.to_string(), url.to_string());
        }
    }
    Ok(LiveConfig {
        key_names,
        stub_urls,
        caps,
        only,
    })
}

/// The Gemini list prefixes every id with `models/`; the bare id works.
pub(crate) fn strip_models_prefix(id: &str) -> &str {
    id.strip_prefix("models/").unwrap_or(id)
}

/// The free models the trial may use per provider. OpenRouter ids carry
/// their own `:free` mark; the other providers name exact ids observed
/// free. Anything else is refused, never picked by position: extend this
/// list only with ids seen free, or the trial refuses the provider.
fn free_models(provider: &str) -> &'static [&'static str] {
    match provider {
        "nim" => &["nvidia/nemotron-3.5-lightning-30b-a3b"],
        "groq" => &["openai/gpt-oss-20b"],
        "gemini" => &["gemini-3.1-flash-lite"],
        _ => &[],
    }
}

/// Order among several free OpenRouter ids: the rate case wants the
/// flaky gemma pick first and the stable nemotron pick last. A free id
/// outside this order still counts as free and is picked after these.
fn openrouter_rank(bare: &str) -> usize {
    ["gemma", "nemotron"]
        .iter()
        .position(|want| bare.contains(want))
        .unwrap_or(usize::MAX)
}

/// Free models that judge or measure a text instead of answering it.
fn answers_a_chat(bare: &str) -> bool {
    !["guard", "safety", "embed", "rerank", "moderation"]
        .iter()
        .any(|other| bare.contains(other))
}

/// Pick up to `want` models from a runtime list: OpenRouter only `:free`
/// ids, the other providers only their listed free models, deduplicated.
/// Empty means the provider is refused.
pub(crate) fn pick_models(provider: &str, ids: &[String], want: usize) -> Vec<String> {
    let mut ranked: Vec<(usize, usize, String)> = ids
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let bare = strip_models_prefix(id);
            if provider == "openrouter" {
                if !bare.ends_with(":free") || !answers_a_chat(bare) {
                    return None;
                }
                Some((openrouter_rank(bare), index, bare.to_string()))
            } else if free_models(provider).contains(&bare) {
                Some((0, index, bare.to_string()))
            } else {
                None
            }
        })
        .collect();
    ranked.sort();
    let mut seen = std::collections::HashSet::new();
    ranked.retain(|(_, _, id)| seen.insert(id.clone()));
    // One model of each maker first: what is busy is often a whole maker.
    let mut makers = std::collections::HashSet::new();
    let (first, rest): (Vec<_>, Vec<_>) = ranked
        .into_iter()
        .partition(|(_, _, id)| makers.insert(id.split('/').next().unwrap_or_default().to_owned()));
    let ranked = first.into_iter().chain(rest);
    ranked.take(want).map(|(_, _, id)| id).collect()
}

/// The per-provider request count. One relay request counts against every
/// entry's provider, so the actual upstream calls never exceed these
/// counts; past the cap the request is refused before it is sent.
pub(crate) struct LiveBudget {
    counts: HashMap<String, usize>,
    caps: HashMap<String, usize>,
}

impl LiveBudget {
    pub(crate) fn new() -> Self {
        Self::capped(HashMap::new())
    }

    fn capped(caps: HashMap<String, usize>) -> Self {
        Self {
            counts: HashMap::new(),
            caps,
        }
    }

    fn cap(&self, provider: &str) -> usize {
        self.caps.get(provider).copied().unwrap_or(REQUEST_CAP)
    }

    pub(crate) fn take(&mut self, route: &str, providers: &[&str]) -> Result<(), String> {
        let mut need: HashMap<&str, usize> = HashMap::new();
        for provider in providers {
            *need.entry(provider).or_insert(0) += 1;
        }
        for (provider, count) in &need {
            let cap = self.cap(provider);
            if self.count(provider) + count > cap {
                return Err(format!(
                    "route {route} would pass the {cap}-request cap for {provider}"
                ));
            }
        }
        for (provider, count) in need {
            *self.counts.entry(provider.to_string()).or_insert(0) += count;
        }
        Ok(())
    }

    pub(crate) fn count(&self, provider: &str) -> usize {
        self.counts.get(provider).copied().unwrap_or(0)
    }
}

/// Whether an answer carries a key value back: a provider echoing the key
/// fails the case on the spot.
pub(crate) fn response_leaks(body: &str, secrets: &[&str]) -> bool {
    secrets
        .iter()
        .any(|secret| !secret.is_empty() && body.contains(secret))
}

/// An error snippet that never carries a key value.
fn safe_snippet(body: &str, secrets: &[String]) -> String {
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    if response_leaks(body, &refs) {
        return "[the answer echoed a key value; hidden]".to_string();
    }
    body.chars().take(1500).collect()
}

struct ChatReply {
    status: u16,
    body: String,
}

/// One chat request through a case relay's socket. Reads to the close,
/// like the program the relay serves would.
fn post_chat(socket: &Path, token: &str, body: &str) -> Result<ChatReply, String> {
    let mut stream = UnixStream::connect(socket).map_err(|e| format!("relay socket: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(300)))
        .map_err(|e| format!("socket timeout: {e}"))?;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("relay write: {e}"))?;
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .map_err(|e| format!("relay read: {e}"))?;
    let status = answer
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let body = answer
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    let body = if answer.to_lowercase().contains("transfer-encoding: chunked") {
        dechunk(&body)
    } else {
        body
    };
    Ok(ChatReply { status, body })
}

fn dechunk(body: &str) -> String {
    let mut out = Vec::new();
    let mut rest = body.as_bytes();
    while let Some(end) = rest.iter().position(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(&rest[..end]);
        let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("").trim(), 16)
            .unwrap_or(0);
        rest = &rest[end + 1..];
        if size == 0 || rest.len() < size {
            break;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if let Some(stripped) = rest.strip_prefix(b"\r\n") {
            rest = stripped;
        } else if let Some(stripped) = rest.strip_prefix(b"\n") {
            rest = stripped;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Streamed {
    content: String,
    deltas: usize,
    done: bool,
}

fn parse_sse(body: &str) -> Streamed {
    let mut content = String::new();
    let mut deltas = 0;
    let mut done = false;
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            done = true;
            continue;
        }
        let Ok(event) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(text) = event
            .pointer("/choices/0/delta/content")
            .and_then(|v| v.as_str())
        {
            deltas += 1;
            content.push_str(text);
        }
    }
    Streamed {
        content,
        deltas,
        done,
    }
}

/// The provider's own model list at run time. No redirects, so the key
/// goes to the listed address only; no proxy for plain http.
fn fetch_models(base_url: &str, key: &str, secrets: &[String]) -> Result<Vec<String>, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none());
    if base_url.starts_with("http://") {
        builder = builder.no_proxy();
    }
    let client = builder.build().map_err(|e| format!("http client: {e}"))?;
    let answer = client
        .get(format!("{base_url}models"))
        .bearer_auth(key)
        .send()
        .map_err(|e| format!("GET models: {e}"))?;
    if !answer.status().is_success() {
        return Err(format!("GET models: {}", answer.status()));
    }
    let body = answer.text().map_err(|e| format!("models body: {e}"))?;
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    if response_leaks(&body, &refs) {
        return Err("the models list echoed a key value".to_string());
    }
    let list: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "models list is not json".to_string())?;
    let ids = list
        .get("data")
        .and_then(|data| data.as_array())
        .map(|data| {
            data.iter()
                .filter_map(|row| row.get("id").and_then(|id| id.as_str()).map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Err("models list is empty".to_string());
    }
    Ok(ids)
}

struct LiveProvider {
    id: String,
    key: String,
    base_url: String,
    models: Vec<String>,
}

struct CaseRoute {
    relay: TurnRelay,
    _data: tempfile::TempDir,
}

/// One case's route through the real relay path: the same config builder,
/// gateway, budget, health sink, and day ledger production uses. The keys
/// come from the environment and are never stored anywhere.
fn open_case_route(name: &str, entries: &[(&LiveProvider, &str)]) -> Result<CaseRoute, String> {
    let data = tempfile::tempdir().map_err(|e| format!("case dir: {e}"))?;
    let parts: Vec<(&str, &str, &str, &str)> = entries
        .iter()
        .map(|(provider, model)| {
            (
                provider.id.as_str(),
                provider.base_url.as_str(),
                provider.key.as_str(),
                *model,
            )
        })
        .collect();
    let day = Arc::new(StoredDay::new(data.path(), name, DAY_TOKENS));
    let health = StoredHealth::new(data.path(), name);
    let relay = open_trial_route(name, &parts, TURN_TOKENS, day, health, data.path())
        .map_err(|_| format!("route {name} could not be opened"))?;
    Ok(CaseRoute { relay, _data: data })
}

/// A chat body with no `store` field: providers that refuse it (the trial:
/// Gemini) answer 400 instead of serving.
fn chat_request(model: &str, prompt: &str, max_tokens: u32) -> String {
    serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
    })
    .to_string()
}

fn stream_request(model: &str, prompt: &str, max_tokens: u32) -> String {
    serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "stream": true,
        "stream_options": {"include_usage": true},
    })
    .to_string()
}

fn tool_request(model: &str, prompt: &str) -> String {
    serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 512,
        "tools": [{"type": "function", "function": {
            "name": "list_files",
            "description": "List the files in the repository.",
            "parameters": {"type": "object", "properties": {}},
        }}],
        "tool_choice": {"type": "function", "function": {"name": "list_files"}},
    })
    .to_string()
}

struct LiveState {
    budget: LiveBudget,
    secrets: Vec<String>,
    out: Vec<String>,
    /// Models that served, and models that answered 429, in this run.
    served: Vec<(String, String)>,
    busy: Vec<(String, String)>,
}

fn say(state: &mut LiveState, line: String) {
    state.out.push(format!("live-trial: {line}"));
}

type Case = fn(&[LiveProvider], &mut LiveState) -> Result<Verdict, Verdict>;

/// The case that runs once for each provider.
const ALONE: &str = "alone";
/// The others, in their order.
const CASES: [(&str, Case); 5] = [
    ("bad-first", case_bad_first),
    ("rate-first", case_rate_first),
    ("broken", case_broken),
    ("stream", case_stream),
    ("tool", case_tool),
];

/// How one case ended. A provider that is busy says nothing about the relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Ok,
    Busy,
    Failed,
}

fn ok(state: &mut LiveState, case: &str, who: &str, words: &str) -> Verdict {
    say(state, format!("case {} ok: {words}", named(case, who)));
    Verdict::Ok
}

fn busy(state: &mut LiveState, case: &str, who: &str, reason: &str) -> Verdict {
    let case = named(case, who);
    say(state, format!("case {case} BUSY, not judged: {reason}"));
    Verdict::Busy
}

fn fail(state: &mut LiveState, case: &str, who: &str, reason: &str) -> Verdict {
    say(state, format!("case {} FAILED: {reason}", named(case, who)));
    Verdict::Failed
}

fn named(case: &str, who: &str) -> String {
    if who.is_empty() {
        case.to_owned()
    } else {
        format!("{case} {who}")
    }
}

/// A 200 with no key value in it.
fn check_ok(
    case: &str,
    who: &str,
    reply: &ChatReply,
    state: &mut LiveState,
) -> Result<(), Verdict> {
    no_key(case, who, reply, state)?;
    if reply.status != 200 {
        let said = safe_snippet(&reply.body, &state.secrets);
        let reason = format!("status {}: {said}", reply.status);
        return Err(if reply.status == 429 {
            busy(state, case, who, &reason)
        } else {
            fail(state, case, who, &reason)
        });
    }
    Ok(())
}

fn no_key(case: &str, who: &str, reply: &ChatReply, state: &mut LiveState) -> Result<(), Verdict> {
    let refs: Vec<&str> = state.secrets.iter().map(String::as_str).collect();
    if response_leaks(&reply.body, &refs) {
        return Err(fail(state, case, who, "the answer echoed a key value"));
    }
    Ok(())
}

fn total_served(relay: &TurnRelay) -> u64 {
    relay
        .usage()
        .map(|usage| usage.providers.iter().map(|served| served.requests).sum())
        .unwrap_or(0)
}

fn served_requests(relay: &TurnRelay, provider: &str, model: &str) -> u64 {
    relay
        .usage()
        .map(|usage| {
            usage
                .providers
                .iter()
                .filter(|served| served.provider == provider && served.model == model)
                .map(|served| served.requests)
                .sum()
        })
        .unwrap_or(0)
}

fn served_summary(relay: &TurnRelay) -> String {
    match relay.usage() {
        Some(usage) if !usage.providers.is_empty() => usage
            .providers
            .iter()
            .map(|served| format!("{}/{} x{}", served.provider, served.model, served.requests))
            .collect::<Vec<_>>()
            .join(", "),
        _ => "none".to_string(),
    }
}

type Entry<'a> = (&'a LiveProvider, &'a str);

/// Open a route over `entries` and send one request. Past the cap nothing is
/// sent, and the case is not judged.
fn ask(
    case: &str,
    who: &str,
    entries: &[Entry<'_>],
    body: &str,
    state: &mut LiveState,
) -> Result<(CaseRoute, ChatReply), Verdict> {
    let route =
        open_case_route(case, entries).map_err(|problem| fail(state, case, who, &problem))?;
    let reply = ask_again(case, who, &route, entries, body, state)?;
    Ok((route, reply))
}

fn ask_again(
    case: &str,
    who: &str,
    route: &CaseRoute,
    entries: &[Entry<'_>],
    body: &str,
    state: &mut LiveState,
) -> Result<ChatReply, Verdict> {
    let names: Vec<&str> = entries.iter().map(|(one, _)| one.id.as_str()).collect();
    if let Err(problem) = state.budget.take(case, &names) {
        return Err(busy(state, case, who, &problem));
    }
    post_chat(route.relay.socket(), route.relay.token(), body)
        .map_err(|problem| fail(state, case, who, &problem))
}

/// Ask one entry after the other until one is not busy.
fn ask_free<'a>(
    case: &str,
    who: &str,
    entries: &[Entry<'a>],
    body: &str,
    state: &mut LiveState,
) -> Result<(CaseRoute, ChatReply, Entry<'a>), Verdict> {
    for entry in entries {
        let (route, reply) = ask(case, who, std::slice::from_ref(entry), body, state)?;
        if reply.status != 429 {
            check_ok(case, who, &reply, state)?;
            return Ok((route, reply, *entry));
        }
        no_key(case, who, &reply, state)?;
        state.busy.push((entry.0.id.clone(), entry.1.to_owned()));
    }
    let tried: Vec<&str> = entries.iter().map(|(_, model)| *model).collect();
    let reason = format!("every model answered 429: {}", tried.join(", "));
    Err(busy(state, case, who, &reason))
}

/// Every model of the trial, those that served before first and those that
/// were busy last.
fn by_health<'a>(providers: &'a [LiveProvider], state: &LiveState) -> Vec<Entry<'a>> {
    let mut entries: Vec<Entry<'a>> = providers
        .iter()
        .flat_map(|one| one.models.iter().map(move |model| (one, model.as_str())))
        .collect();
    let is_in = |list: &[(String, String)], entry: &Entry<'_>| {
        list.iter()
            .any(|(id, model)| *id == entry.0.id && model == entry.1)
    };
    entries.sort_by_key(|entry| {
        if is_in(&state.served, entry) {
            0
        } else if is_in(&state.busy, entry) {
            2
        } else {
            1
        }
    });
    entries
}

/// Each provider alone: one route with one entry. A busy model leaves its
/// place to the provider's next free one, and one provider's end does not keep
/// the next from its turn.
fn case_alone(provider: &LiveProvider, state: &mut LiveState) -> Result<Verdict, Verdict> {
    let (case, who) = ("alone", provider.id.as_str());
    let entries: Vec<Entry<'_>> = provider
        .models
        .iter()
        .map(|model| (provider, model.as_str()))
        .collect();
    let body = chat_request(case, "Reply with exactly: OK", 512);
    let (route, reply, entry) = ask_free(case, who, &entries, &body, state)?;
    state.served.push((entry.0.id.clone(), entry.1.to_owned()));
    let answer: serde_json::Value = serde_json::from_str(&reply.body)
        .map_err(|_| fail(state, case, who, "the answer is not json"))?;
    let text = answer
        .pointer("/choices/0/message/content")
        .and_then(|content| content.as_str())
        .unwrap_or_default();
    if text.trim().is_empty() {
        let cut = answer
            .pointer("/choices/0/finish_reason")
            .and_then(|reason| reason.as_str())
            == Some("length");
        return Err(if cut {
            busy(
                state,
                case,
                who,
                "the model used up its answer before a word",
            )
        } else {
            fail(state, case, who, "the answer is empty")
        });
    }
    let served = format!("served by {}", served_summary(&route.relay));
    Ok(ok(state, case, who, &served))
}

/// First entry an unknown model: the next entry serves.
fn case_bad_first(providers: &[LiveProvider], state: &mut LiveState) -> Result<Verdict, Verdict> {
    let case = "bad-first";
    let first = &providers[0];
    // Another provider where there is one, and one that served before.
    let rest = by_health(providers, state);
    let second = rest
        .iter()
        .find(|(one, _)| one.id != first.id)
        .or(rest.first())
        .copied()
        .expect("setup refuses providers without a pick");
    let entries = [(first, "no-such-model-live-trial"), second];
    let body = chat_request(case, "Reply with exactly: OK", 512);
    let (route, reply) = ask(case, "", &entries, &body, state)?;
    check_ok(case, "", &reply, state)?;
    if served_requests(&route.relay, &second.0.id, second.1) == 0 {
        return Err(fail(state, case, "", "the second entry did not serve"));
    }
    let served = format!("served by {} after failover", served_summary(&route.relay));
    Ok(ok(state, case, "", &served))
}

/// First entry busy: the next one serves in the same request. Needs an entry
/// that is busy just now, so one that was busy before goes first.
fn case_rate_first(providers: &[LiveProvider], state: &mut LiveState) -> Result<Verdict, Verdict> {
    let case = "rate-first";
    let entries = by_health(providers, state);
    let (Some(first), Some(second)) = (entries.last(), entries.first()) else {
        return Err(busy(state, case, "", "no model to ask"));
    };
    if entries.len() < 2 {
        return Err(busy(state, case, "", "needs two models"));
    }
    let entries = [*first, *second];
    let body = chat_request(case, "Reply with exactly: OK", 512);
    let (route, reply) = ask(case, "", &entries, &body, state)?;
    check_ok(case, "", &reply, state)?;
    let total = total_served(&route.relay);
    if total != 1 {
        let reason = format!("usage counts {total} of 1 request");
        return Err(fail(state, case, "", &reason));
    }
    if served_requests(&route.relay, &first.0.id, first.1) == 1 {
        return Err(busy(
            state,
            case,
            "",
            "nobody was busy, so nothing was handed over",
        ));
    }
    let words = format!(
        "{} was busy, served by {}",
        first.1,
        served_summary(&route.relay)
    );
    Ok(ok(state, case, "", &words))
}

/// All entries broken: the turn fails, and the error holds no key.
fn case_broken(providers: &[LiveProvider], state: &mut LiveState) -> Result<Verdict, Verdict> {
    let case = "broken";
    let first = &providers[0];
    let second = providers.get(1).unwrap_or(first);
    let entries = [
        (first, "no-such-model-live-trial-a"),
        (second, "no-such-model-live-trial-b"),
    ];
    let body = chat_request(case, "Reply with exactly: OK", 64);
    let (_route, reply) = ask(case, "", &entries, &body, state)?;
    no_key(case, "", &reply, state)?;
    Ok(match reply.status {
        200 => fail(state, case, "", "a broken route served"),
        429 => busy(
            state,
            case,
            "",
            "a provider answered 429 to an unknown model",
        ),
        status => {
            let words = format!("turn failed as expected ({status}), no key in the error");
            ok(state, case, "", &words)
        }
    })
}

/// A streamed answer: deltas, `[DONE]`, and counted usage.
fn case_stream(providers: &[LiveProvider], state: &mut LiveState) -> Result<Verdict, Verdict> {
    let case = "stream";
    let entries = by_health(providers, state);
    let body = stream_request(case, "Reply with exactly: OK", 512);
    let (route, reply, _) = ask_free(case, "", &entries, &body, state)?;
    let streamed = parse_sse(&reply.body);
    if !streamed.done || streamed.deltas == 0 || streamed.content.is_empty() {
        return Err(fail(
            state,
            case,
            "",
            "the stream has no deltas or no [DONE]",
        ));
    }
    if total_served(&route.relay) == 0 {
        return Err(fail(state, case, "", "the stream counted no usage"));
    }
    let words = format!(
        "{} deltas, [DONE], usage counted, served by {}",
        streamed.deltas,
        served_summary(&route.relay)
    );
    Ok(ok(state, case, "", &words))
}

/// A tool call: `list_files` over the toy repository the trial makes
/// itself, then the final answer with the tool's result.
fn make_toy_repo() -> Result<tempfile::TempDir, String> {
    let toy = tempfile::tempdir().map_err(|e| format!("toy repo: {e}"))?;
    std::fs::write(
        toy.path().join("README.md"),
        "A toy repository the live trial makes itself.\n",
    )
    .map_err(|e| format!("toy repo: {e}"))?;
    std::fs::write(
        toy.path().join("notes.txt"),
        "A second file for the list_files tool.\n",
    )
    .map_err(|e| format!("toy repo: {e}"))?;
    Ok(toy)
}

fn execute_list_files(toy: &Path) -> Result<String, String> {
    let mut names: Vec<String> = Vec::new();
    let entries = std::fs::read_dir(toy).map_err(|e| format!("list_files: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("list_files: {e}"))?;
        if entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names.join("\n"))
}

fn case_tool(providers: &[LiveProvider], state: &mut LiveState) -> Result<Verdict, Verdict> {
    let case = "tool";
    let toy = make_toy_repo().map_err(|problem| fail(state, case, "", &problem))?;
    // The best model of each provider: a conversation of two requests goes on
    // with the next one when a provider fails in between.
    let mut entries = by_health(providers, state);
    let mut named = std::collections::HashSet::new();
    entries.retain(|(provider, _)| named.insert(provider.id.clone()));
    let prompt = "List the files in this repository.";
    let body = tool_request(case, prompt);
    let (route, reply) = ask(case, "", &entries, &body, state)?;
    check_ok(case, "", &reply, state)?;
    let first_answer: serde_json::Value = serde_json::from_str(&reply.body)
        .map_err(|_| fail(state, case, "", "the tool answer is not json"))?;
    let call = |name: &str| {
        first_answer
            .pointer(&format!("/choices/0/message/tool_calls/0/{name}"))
            .and_then(|value| value.as_str())
    };
    if call("function/name") != Some("list_files") {
        return Err(fail(state, case, "", "the model did not call list_files"));
    }
    let Some(call_id) = call("id") else {
        return Err(fail(state, case, "", "the tool call has no id"));
    };
    let result =
        execute_list_files(toy.path()).map_err(|problem| fail(state, case, "", &problem))?;
    if !result.contains("README.md") || !result.contains("notes.txt") {
        return Err(fail(state, case, "", "the tool missed the toy files"));
    }
    let followup = serde_json::json!({
        "model": case,
        "messages": [
            {"role": "user", "content": prompt},
            first_answer.pointer("/choices/0/message"),
            {"role": "tool", "tool_call_id": call_id, "content": result},
        ],
        "max_tokens": 512,
    })
    .to_string();
    let reply = ask_again(case, "", &route, &entries, &followup, state)?;
    check_ok(case, "", &reply, state)?;
    let answer: serde_json::Value = serde_json::from_str(&reply.body).unwrap_or_default();
    let content = answer
        .pointer("/choices/0/message/content")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    if content.is_empty() {
        return Err(fail(state, case, "", "the final answer is empty"));
    }
    let words = format!(
        "list_files called, final answer served by {}",
        served_summary(&route.relay)
    );
    Ok(ok(state, case, "", &words))
}

/// The count per provider. The budget refuses past the cap before a
/// request is sent, so reaching here proves it; asserted anyway.
fn case_counts(providers: &[LiveProvider], state: &mut LiveState) -> Result<Verdict, Verdict> {
    let mut over = false;
    let line = providers
        .iter()
        .map(|provider| {
            let (count, cap) = (
                state.budget.count(&provider.id),
                state.budget.cap(&provider.id),
            );
            over |= count > cap;
            format!("{}={count}/{cap}", provider.id)
        })
        .collect::<Vec<_>>()
        .join(" ");
    if over {
        return Err(fail(state, "counts", "", "a provider passed its cap"));
    }
    Ok(ok(state, "counts", "", &format!("{line} (requests/cap)")))
}

pub(crate) fn run_live(
    config: &LiveConfig,
    read_key: &dyn Fn(&str) -> Option<String>,
) -> (i32, Vec<String>) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut state = LiveState {
        budget: LiveBudget::capped(config.caps.clone()),
        secrets: Vec::new(),
        out: Vec::new(),
        served: Vec::new(),
        busy: Vec::new(),
    };
    let table = match wefton_model_rules::gateway_oxllm::provider_table() {
        Ok(table) => table,
        Err(problem) => {
            state
                .out
                .push(format!("live-trial: provider table: {problem:?}"));
            return (1, state.out);
        }
    };
    let mut providers: Vec<LiveProvider> = Vec::new();
    for (id, _) in PROVIDERS {
        if state.budget.cap(id) == 0 {
            say(&mut state, format!("provider {id}: cap 0, skipped"));
            continue;
        }
        let name = config.key_env(id);
        let key = read_key(&name).unwrap_or_default();
        if key.is_empty() {
            say(
                &mut state,
                format!("provider {id}: key {name} is not set, skipped"),
            );
            continue;
        }
        let base_url = match config.stub_base_url(id) {
            Some(url) => url,
            None => match table.iter().find(|row| row.id == id) {
                Some(row) => row.base_url.clone(),
                None => {
                    say(
                        &mut state,
                        format!("provider {id}: not in the provider table, refused"),
                    );
                    continue;
                }
            },
        };
        if let Err(problem) = state.budget.take("list", &[id]) {
            say(&mut state, format!("provider {id}: refused, {problem}"));
            continue;
        }
        let probe = vec![key.clone()];
        let ids = match fetch_models(&base_url, &key, &probe) {
            Ok(ids) => ids,
            Err(problem) => {
                say(&mut state, format!("provider {id}: refused, {problem}"));
                continue;
            }
        };
        let want = if id == "openrouter" { 5 } else { 1 };
        let models = pick_models(id, &ids, want);
        if models.is_empty() {
            say(
                &mut state,
                format!(
                    "provider {id}: refused, no usable model in its list of {}",
                    ids.len()
                ),
            );
            continue;
        }
        say(
            &mut state,
            format!(
                "provider {id}: key {name} is set, {} models, picked {}",
                ids.len(),
                models.join(", ")
            ),
        );
        state.secrets.push(key.clone());
        providers.push(LiveProvider {
            id: id.to_string(),
            key,
            base_url,
            models,
        });
    }
    if providers.is_empty() {
        state
            .out
            .push("live-trial: no provider with a key and a usable model".to_string());
        return (2, state.out);
    }
    let runs = |case: &str| config.only.as_deref().is_none_or(|only| only == case);
    let mut verdicts: Vec<Verdict> = Vec::new();
    if runs(ALONE) {
        for provider in &providers {
            verdicts.push(case_alone(provider, &mut state).unwrap_or_else(|other| other));
        }
    }
    for (name, case) in CASES {
        if runs(name) {
            verdicts.push(case(&providers, &mut state).unwrap_or_else(|other| other));
        }
    }
    verdicts.push(case_counts(&providers, &mut state).unwrap_or_else(|other| other));
    let count = |wanted| verdicts.iter().filter(|one| **one == wanted).count();
    let failed = count(Verdict::Failed);
    let line = format!(
        "RESULT ok={} busy={} failed={failed}",
        count(Verdict::Ok),
        count(Verdict::Busy)
    );
    say(&mut state, line);
    (i32::from(failed > 0), state.out)
}

/// The live-provider routing trial against real keys: only runs when
/// `WEFTON_LIVE_TRIAL=1`, so ordinary test runs skip it. Only the NAMES
/// of key variables are configured (`WEFTON_LIVE_TRIAL_ARGS` carries
/// `--key-env` overrides the way the script passes them); values are
/// read from the environment, go to their own provider only, and are
/// never printed or stored. See `scripts/provider-live-trial.sh`.
#[test]
fn live_trial_with_real_keys() {
    if std::env::var("WEFTON_LIVE_TRIAL").as_deref() != Ok("1") {
        println!("live trial skipped: WEFTON_LIVE_TRIAL is not 1");
        return;
    }
    let parts: Vec<String> = std::env::var("WEFTON_LIVE_TRIAL_ARGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let (code, out) = match parse_live_args(parts.into_iter()) {
        Ok(config) => run_live(&config, &|name| std::env::var(name).ok()),
        Err(problem) => (
            2,
            vec![
                format!("live-trial: {problem}"),
                "live-trial: usage: WEFTON_LIVE_TRIAL_ARGS=\"[--key-env PROVIDER=NAME]... [--cap PROVIDER=N]... [--only CASE] [--allow-stub-urls --stub-base-urls PROVIDER=URL,...]\""
                    .to_string(),
            ],
        ),
    };
    for line in &out {
        println!("{line}");
    }
    assert_eq!(code, 0, "the live trial failed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openrouter_pick_needs_free_suffix() {
        assert!(pick_models("openrouter", &["some/model".to_string()], 1).is_empty());
        let ids = vec![
            "paid/model".to_string(),
            "google/gemma-4-31b-it:free".to_string(),
        ];
        assert_eq!(
            pick_models("openrouter", &ids, 1),
            vec!["google/gemma-4-31b-it:free".to_string()]
        );
    }

    #[test]
    fn gemini_models_prefix_is_stripped() {
        assert_eq!(
            strip_models_prefix("models/gemini-3.1-flash-lite"),
            "gemini-3.1-flash-lite"
        );
        assert_eq!(
            strip_models_prefix("gemini-3.1-flash-lite"),
            "gemini-3.1-flash-lite"
        );
        let ids = vec!["models/gemini-3.1-flash-lite".to_string()];
        assert_eq!(
            pick_models("gemini", &ids, 1),
            vec!["gemini-3.1-flash-lite".to_string()]
        );
    }

    #[test]
    fn nim_pick_prefers_nemotron_then_first() {
        let ids = vec![
            "other/model".to_string(),
            "nvidia/nemotron-3.5-lightning-30b-a3b".to_string(),
        ];
        assert_eq!(
            pick_models("nim", &ids, 1),
            vec!["nvidia/nemotron-3.5-lightning-30b-a3b".to_string()]
        );
        assert!(
            pick_models("nim", &["other/model".to_string()], 1).is_empty(),
            "a non-free id is refused, never picked by position"
        );
        assert!(pick_models("nim", &[], 1).is_empty());
    }

    #[test]
    fn non_free_models_are_refused_for_every_provider() {
        assert!(
            pick_models("gemini", &["gemini-2.5-pro-exp-paid".to_string()], 1).is_empty(),
            "a paid gemini id is refused"
        );
        assert!(
            pick_models("groq", &["meta-llama/paid-beast".to_string()], 1).is_empty(),
            "a non-listed groq id is refused even when it names a free class"
        );
        assert!(
            pick_models("groq", &["openai/gpt-oss-20b".to_string()], 1)
                == vec!["openai/gpt-oss-20b".to_string()]
        );
        assert!(
            pick_models("openrouter", &["some/model".to_string()], 1).is_empty(),
            "openrouter without :free is refused"
        );
    }

    #[test]
    fn openrouter_pick_dedups_repeated_free_ids() {
        let ids = vec!["a/model:free".to_string(), "a/model:free".to_string()];
        assert_eq!(
            pick_models("openrouter", &ids, 2),
            vec!["a/model:free".to_string()]
        );
    }

    #[test]
    fn openrouter_pick_dedups_non_adjacent_free_ids() {
        let ids = vec![
            "google/gemma-1:free".to_string(),
            "google/gemma-2:free".to_string(),
            "google/gemma-1:free".to_string(),
        ];
        assert_eq!(
            pick_models("openrouter", &ids, 3),
            vec![
                "google/gemma-1:free".to_string(),
                "google/gemma-2:free".to_string(),
            ]
        );
    }

    #[test]
    fn budget_counts_duplicate_providers_per_occurrence() {
        let mut budget = LiveBudget::new();
        for _ in 0..19 {
            assert!(budget.take("single", &["solo"]).is_ok());
        }
        assert!(
            budget.take("double", &["solo", "solo"]).is_err(),
            "19 + a double-counted request must not pass the 20 cap"
        );
        assert_eq!(budget.count("solo"), 19);
        let mut budget = LiveBudget::new();
        for _ in 0..10 {
            assert!(budget.take("double", &["duo", "duo"]).is_ok());
        }
        assert_eq!(budget.count("duo"), 20);
        assert!(budget.take("double", &["duo", "duo"]).is_err());
    }

    #[test]
    fn a_cap_is_never_above_the_most_and_zero_leaves_a_provider_out() {
        let parse = |cap: &str| parse_live_args(["--cap", cap].map(str::to_string).into_iter());
        assert_eq!(parse("nim=17").unwrap().caps["nim"], 17);
        assert_eq!(parse("groq=0").unwrap().caps["groq"], 0);
        for bad in ["nim=21", "nim=-1", "nim", "other=3"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let mut budget = LiveBudget::capped(parse("nim=2").unwrap().caps);
        assert!(budget.take("one", &["nim"]).is_ok());
        assert!(budget.take("two", &["nim", "nim"]).is_err());
        assert!(budget.take("one", &["nim"]).is_ok());
        assert!(budget.take("one", &["nim"]).is_err());
    }

    #[test]
    fn free_picks_take_each_maker_first_and_no_judge() {
        let ids = [
            "google/gemma-a:free",
            "google/gemma-b:free",
            "nvidia/nemotron-guard:free",
            "nvidia/nemotron-c:free",
            "other/d:free",
        ]
        .map(str::to_string);
        assert_eq!(
            pick_models("openrouter", &ids, 5),
            [
                "google/gemma-a:free",
                "nvidia/nemotron-c:free",
                "other/d:free",
                "google/gemma-b:free"
            ]
        );
    }

    #[test]
    fn stub_url_host_must_be_loopback_exactly() {
        for url in [
            "http://localhost.evil.com/v1/",
            "http://localhost@evil.com/v1/",
            "http://127.0.0.1.evil.com/v1/",
            "https://localhost/v1/",
            "http://[::1]@evil.com/v1/",
            "http://[::1].evil.com/v1/",
            "http://[::1]:badport/v1/",
            "http://[localhost]/v1/",
            "http://[127.0.0.1]/v1/",
            "http://127.0.0.1%09@evil.com/v1/",
            "http://evil.com/#http://localhost/",
            "http://localhost%2eevil.com/v1/",
        ] {
            let args = vec![
                "--allow-stub-urls".to_string(),
                "--stub-base-urls".to_string(),
                format!("nim={url}"),
            ];
            assert!(
                parse_live_args(args.into_iter()).is_err(),
                "{url} must be refused"
            );
        }
        for url in [
            "http://localhost/v1/",
            "http://localhost:9/v1/",
            "http://127.0.0.1/v1/",
            "http://127.0.0.1:9/v1/",
            "http://[::1]:9/v1/",
        ] {
            let args = vec![
                "--allow-stub-urls".to_string(),
                "--stub-base-urls".to_string(),
                format!("nim={url}"),
            ];
            assert!(
                parse_live_args(args.into_iter()).is_ok(),
                "{url} must be accepted"
            );
        }
    }

    #[test]
    fn openrouter_pick_two_distinct_free_models() {
        let ids = vec![
            "google/gemma-4-31b-it:free".to_string(),
            "nvidia/nemotron-3.5-lightning:free".to_string(),
        ];
        assert_eq!(
            pick_models("openrouter", &ids, 2),
            vec![
                "google/gemma-4-31b-it:free".to_string(),
                "nvidia/nemotron-3.5-lightning:free".to_string(),
            ]
        );
        assert_eq!(pick_models("openrouter", &ids[..1], 2), ids[..1].to_vec());
    }

    #[test]
    fn budget_refuses_past_twenty_per_provider() {
        let mut budget = LiveBudget::new();
        for _ in 0..20 {
            assert!(budget.take("openrouter", &["openrouter"]).is_ok());
        }
        assert!(budget.take("openrouter", &["openrouter"]).is_err());
        // Another provider is unaffected.
        assert!(budget.take("groq", &["groq"]).is_ok());
        // One relay request counts against every entry's provider.
        let mut budget = LiveBudget::new();
        assert!(budget.take("cross", &["openrouter", "nim"]).is_ok());
        assert_eq!(budget.count("openrouter"), 1);
        assert_eq!(budget.count("nim"), 1);
    }

    #[test]
    fn stub_urls_need_the_allow_flag() {
        let args = vec![
            "--stub-base-urls".to_string(),
            "nim=http://127.0.0.1:9/v1/".to_string(),
        ];
        assert!(parse_live_args(args.into_iter()).is_err());
        let args = vec![
            "--allow-stub-urls".to_string(),
            "--stub-base-urls".to_string(),
            "nim=http://127.0.0.1:9/v1/".to_string(),
        ];
        let config = parse_live_args(args.into_iter()).unwrap();
        assert_eq!(
            config.stub_base_url("nim"),
            Some("http://127.0.0.1:9/v1/".to_string())
        );
    }

    #[test]
    fn non_loopback_stub_url_is_refused() {
        let args = vec![
            "--allow-stub-urls".to_string(),
            "--stub-base-urls".to_string(),
            "nim=http://10.0.0.9/v1/".to_string(),
        ];
        assert!(parse_live_args(args.into_iter()).is_err());
    }

    #[test]
    fn key_env_names_default_and_override() {
        let config = parse_live_args(Vec::new().into_iter()).unwrap();
        assert_eq!(config.key_env("openrouter"), "OPENROUTER_API_KEY");
        assert_eq!(config.key_env("gemini"), "GEMINI_API_KEY");
        let args = vec!["--key-env".to_string(), "nim=STUB_NIM_KEY".to_string()];
        let config = parse_live_args(args.into_iter()).unwrap();
        assert_eq!(config.key_env("nim"), "STUB_NIM_KEY");
        assert_eq!(config.key_env("groq"), "GROQ_API_KEY");
    }

    #[test]
    fn response_leak_scan_finds_key_values() {
        assert!(response_leaks("error sk-live-abc", &["sk-live-abc"]));
        assert!(!response_leaks("error bad-model", &["sk-live-abc"]));
        assert!(!response_leaks("anything", &[]));
    }
}

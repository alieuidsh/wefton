use serde_json::Value as Json;

/// Validate a canonical UUID string for `muse exec --session-id`.
pub fn is_valid_session_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Mint a real RFC 4122 UUIDv4 for a new Muse conversation (never `00000000-...`).
pub fn new_session_uuid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let stack_marker = &seq as *const u64 as usize;
    let mut seed = Vec::with_capacity(64);
    seed.extend_from_slice(&seq.to_le_bytes());
    seed.extend_from_slice(&stack_marker.to_le_bytes());
    if let Ok(id) = wefton_foundation::core_ids::new_id("muse") {
        seed.extend_from_slice(wefton_foundation::core_ids::opaque_id_text(&id).as_bytes());
    }
    let hex = wefton_foundation::sha256_hex::sha256_hex(&seed);
    let mut digest = [0u8; 16];
    for (idx, slot) in digest.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[idx * 2..idx * 2 + 2], 16).unwrap_or(0);
    }
    // Set version 4 and RFC 4122 variant bits.
    digest[6] = (digest[6] & 0x0f) | 0x40;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0],
        digest[1],
        digest[2],
        digest[3],
        digest[4],
        digest[5],
        digest[6],
        digest[7],
        digest[8],
        digest[9],
        digest[10],
        digest[11],
        digest[12],
        digest[13],
        digest[14],
        digest[15]
    )
}

/// Parse Muse's `session.jsonl` bytes (capped by the caller) to extract token usage
/// from `runtime.session` -> `event.kind == "model_completed"` for the latest run
/// (or the requested `run_id` when specified).
pub fn parse_session_jsonl_usage(
    bytes: &[u8],
    target_run_id: Option<&str>,
) -> Option<crate::turn_contract::TurnUsage> {
    struct UsageRow {
        run_id: Option<String>,
        model: Option<String>,
        usage: serde_json::Map<String, Json>,
    }
    let text = String::from_utf8_lossy(bytes);
    let mut latest_run_id: Option<String> = target_run_id.map(str::to_owned);
    let mut rows: Vec<UsageRow> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(Json::Object(record)) = serde_json::from_str::<Json>(trimmed) else {
            continue;
        };
        if record.get("payload_type").and_then(Json::as_str) != Some("runtime.session") {
            continue;
        }
        let Some(Json::Object(payload)) = record.get("payload") else {
            continue;
        };
        let Some(Json::Object(event)) = payload.get("event") else {
            continue;
        };
        if event.get("kind").and_then(Json::as_str) != Some("model_completed") {
            continue;
        }
        let Some(Json::Object(usage)) = event.get("usage") else {
            continue;
        };
        let run_id = payload
            .get("run_id")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if target_run_id.is_none() && run_id.is_some() {
            latest_run_id.clone_from(&run_id);
        }
        let model = event
            .get("model")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        rows.push(UsageRow {
            run_id,
            model,
            usage: usage.clone(),
        });
    }
    let mut input: Option<u64> = None;
    let mut output: Option<u64> = None;
    let mut cache_read: Option<u64> = None;
    let mut cache_write: Option<u64> = None;
    let mut reasoning: Option<u64> = None;
    let mut requests: u64 = 0;
    let mut model: Option<String> = None;
    let add = |acc: &mut Option<u64>, val: Option<u64>| {
        if let Some(v) = val {
            *acc = Some(acc.unwrap_or(0).saturating_add(v));
        }
    };
    for UsageRow {
        run_id,
        model: row_model,
        usage,
    } in rows
    {
        if let Some(want) = latest_run_id.as_deref()
            && run_id.as_deref() != Some(want)
        {
            continue;
        }
        let get = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| usage.get(*k).and_then(Json::as_u64))
        };
        let m_in = get(&["input_tokens", "prompt_tokens"]);
        let m_out = get(&["output_tokens", "completion_tokens"]);
        let m_cr = get(&[
            "cached_tokens",
            "cache_read_tokens",
            "cache_read_input_tokens",
        ]);
        let m_cw = get(&["cache_write_tokens", "cache_creation_input_tokens"]);
        let m_reason = get(&["reasoning_tokens"]);
        if m_in.is_none()
            && m_out.is_none()
            && m_cr.is_none()
            && m_cw.is_none()
            && m_reason.is_none()
        {
            continue;
        }
        add(&mut input, m_in);
        add(&mut output, m_out);
        add(&mut cache_read, m_cr);
        add(&mut cache_write, m_cw);
        add(&mut reasoning, m_reason);
        requests = requests.saturating_add(1);
        if model.is_none() {
            model = row_model;
        }
    }
    if requests == 0 {
        return None;
    }
    Some(crate::turn_contract::TurnUsage {
        counters: crate::usage_records::TokenCounters {
            input_count: input,
            output_count: output,
            cache_read_count: cache_read,
            cache_write_count: cache_write,
            total_count: None,
        },
        source: "meta.muse".to_owned(),
        model,
        providers: Vec::new(),
        reasoning_count: reasoning,
        requests: Some(requests),
    })
}

//! Whatever a program answers, the reader gives rows within bounds or says it
//! cannot read: it never fails itself and never invents a used-up plan.
use super::*;
use crate::read_parse::{select_family, source_families};

/// A small generator with a seed, so a failure can be run again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

const ODD: &[&str] = &[
    "null",
    "true",
    "false",
    "0",
    "1",
    "-1",
    "101",
    "1e400",
    "-1e400",
    "99999999999999999999999999",
    "0.0000000000000000000000001",
    "\"\"",
    "\"0\"",
    "\"2099-99-99T99:99:99Z\"",
    "\"\\u001b[2J\\n\"",
    "[]",
    "{}",
    "[[[[[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]]]]]",
];

/// `value` written out again with some of its parts taken out or replaced.
fn garble(value: &JsonValue, dice: &mut Dice, out: &mut String) {
    if dice.roll(14) == 0 {
        out.push_str(ODD[dice.roll(ODD.len() as u64) as usize]);
        return;
    }
    let quoted = |text: &str, out: &mut String| {
        out.push('"');
        for c in text.chars() {
            match c {
                '"' | '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    };
    match value {
        JsonValue::Object(map) => {
            out.push('{');
            let mut first = true;
            for (key, value) in map {
                if dice.roll(16) == 0 {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                quoted(key, out);
                out.push(':');
                garble(value, dice, out);
            }
            out.push('}');
        }
        JsonValue::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                garble(item, dice, out);
            }
            out.push(']');
        }
        JsonValue::String(text) => quoted(text, out),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Null => out.push_str("null"),
        JsonValue::Number(JsonNumber::Unsigned(n)) => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Signed(n)) => out.push_str(&n.to_string()),
        JsonValue::Number(JsonNumber::Float(n)) => out.push_str(&n.to_string()),
    }
}

fn framed_of(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

#[test]
fn failure_words_name_the_vendor_and_its_repair() {
    for (runtime, login) in [
        ("xai.grok", "wefton login grok"),
        ("google.agy", "wefton login agy"),
        ("github.copilot", "wefton login copilot"),
    ] {
        let (en, _) = failure_text(runtime, "read_failure:usage_source_not_signed_in");
        assert!(
            en.contains("not signed in") && en.contains(login),
            "{runtime}: {en}"
        );
    }
    let (en, _) = failure_text("google.agy", "read_failure:usage_source_executable_missing");
    assert!(en.contains("missing"), "{en}");
    let (en, _) = failure_text("github.copilot", "read_failure:usage_source_unverified");
    assert!(en.contains("not verified"), "{en}");
    let (en, _) = failure_text("google.agy", "read_failure:parse_failure");
    assert!(en.contains("not in a form"), "{en}");
    let (en, _) = failure_text("xai.grok", "read_failure:timeout");
    assert!(en.contains("did not answer in time"), "{en}");
}

#[test]
fn any_answer_gives_rows_within_bounds_or_none() {
    let families = source_families().unwrap();
    let grok = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":40,"resetsAt":"2099-01-01T00:00:00Z","payAsYouGo":{"mode":"off","usedCents":0},"partialFailure":null}"#;
    let agy = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"description":"Models: A 1, B","buckets":[{"id":"g-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"2099-01-01T00:00:00Z"},{"id":"g-5h","window":"5h","disabled":false,"remaining_fraction":0.25,"reset_time":"2099-01-01T00:00:00Z"}]}]}}}"#;
    let quota = r#"{"jsonrpc":"2.0","id":2,"result":{"quotaSnapshots":{"premium_interactions":{"isUnlimitedEntitlement":false,"remainingPercentage":16.4,"resetDate":"2099-01-01T00:00:00Z","overageAllowedWithExhaustedQuota":false}}}}"#;
    let ping = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":4}}"#;
    for (runtime, good) in [
        ("xai.grok", grok),
        ("google.agy", agy),
        ("github.copilot", quota),
    ] {
        let family = select_family(&families, runtime).unwrap();
        let value = parse_json(good).unwrap();
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        for round in 0..6000 {
            let mut body = String::new();
            garble(&value, &mut dice, &mut body);
            // Now and then cut short, or nested far too deep.
            match dice.roll(40) {
                0 => body.truncate(dice.roll(body.len() as u64 + 1) as usize),
                1 => body = "[".repeat(100_000),
                2 => body = "{\"a\":".repeat(100_000),
                _ => {}
            }
            if !body.is_char_boundary(body.len()) {
                continue;
            }
            let said = if runtime == "github.copilot" {
                framed_of(ping) + &framed_of(&body)
            } else {
                body.clone()
            };
            let Ok(answer) = read_answer(&family, &said) else {
                continue;
            };
            for row in &answer.rows {
                let used = row.used_percent;
                assert!(
                    (0.0..=100.0).contains(&used) && (0.0..=100.0).contains(&row.remaining_percent),
                    "round {round}: {said}"
                );
                // Used up only where the answer says that nothing is left.
                if used >= 100.0 {
                    assert!(row.remaining_percent == 0.0, "round {round}: {said}");
                }
                assert!(
                    !row.pool.chars().any(char::is_control)
                        && !row.window.chars().any(char::is_control),
                    "round {round}: {said}"
                );
            }
        }
    }
}

#[test]
fn grok_pay_as_you_go_parses_mode_and_used_cents() {
    let families = source_families().unwrap();
    let family = select_family(&families, "xai.grok").unwrap();
    let on = r#"{"status":"ok","plan":"Pro","period":"weekly","usedPercent":100,"resetsAt":"2099-01-01T00:00:00Z","payAsYouGo":{"mode":"on","usedCents":250},"partialFailure":null}"#;
    let ans = read_answer(&family, on).unwrap();
    assert_eq!(ans.billing.as_deref(), Some("on"));
    assert_eq!(ans.used_cents, Some(250));
    assert!(pay_as_you_go_is_on(ans.billing.as_deref().unwrap()));
    let off = r#"{"status":"ok","plan":"Pro","period":"weekly","usedPercent":25,"resetsAt":"2099-01-01T00:00:00Z","payAsYouGo":{"mode":"off","usedCents":0},"partialFailure":null}"#;
    let ans_off = read_answer(&family, off).unwrap();
    assert_eq!(ans_off.billing.as_deref(), Some("off"));
    assert_eq!(ans_off.used_cents, Some(0));
    assert!(!pay_as_you_go_is_on("off"));
    assert!(!pay_as_you_go_is_on("none"));
    assert!(!pay_as_you_go_is_on("disabled"));
    assert!(!pay_as_you_go_is_on(""));
    // The vendors' cap settings are not "on": `unlimited` only means no
    // monthly cap was set, `capped` that one was set.
    assert!(!pay_as_you_go_is_on("unlimited"));
    assert!(!pay_as_you_go_is_on("capped"));
    assert!(!pay_as_you_go_is_on("Unlimited"));
    assert!(pay_as_you_go_is_on("overage"));
    assert!(grok_reports_no_monthly_cap("xai.grok", "unlimited"));
    assert!(!grok_reports_no_monthly_cap("xai.grok", "capped"));
    assert!(!grok_reports_no_monthly_cap("github.copilot", "unlimited"));
}

#[test]
fn quotahold2_plan_reading_survives_missing_billing_fields() {
    let families = source_families().unwrap();
    let grok = select_family(&families, "xai.grok").unwrap();
    let payload = r#"{"status":"ok","plan":"Pro","period":"weekly","usedPercent":100,"resetsAt":"2099-01-01T00:00:00Z","partialFailure":null}"#;
    let answer = read_answer(&grok, payload).unwrap();
    assert_eq!(answer.rows[0].used_percent, 100.0);
    assert_eq!(answer.billing, None);
    assert_eq!(answer.used_cents, None);
    let payload = payload.replace(
        "\"partialFailure\":null",
        r#""payAsYouGo":{"mode":"unlimited","usedCents":249.5},"partialFailure":null"#,
    );
    let answer = read_answer(&grok, &payload).unwrap();
    assert_eq!(answer.rows[0].used_percent, 100.0);
    assert_eq!(answer.used_cents, None);

    let copilot = select_family(&families, "github.copilot").unwrap();
    let ping = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":4}}"#;
    let quota = r#"{"jsonrpc":"2.0","id":2,"result":{"quotaSnapshots":{"premium_interactions":{"isUnlimitedEntitlement":false,"remainingPercentage":0,"resetDate":"2099-01-01T00:00:00.000Z"}}}}"#;
    let raw = format!(
        "Content-Length: {}\r\n\r\n{ping}Content-Length: {}\r\n\r\n{quota}",
        ping.len(),
        quota.len()
    );
    let answer = read_answer(&copilot, &raw).unwrap();
    assert_eq!(answer.rows[0].remaining_percent, 0.0);
    assert_eq!(answer.billing, None);
}

#[test]
fn copilot_unlimited_is_its_own_answer() {
    let families = source_families().unwrap();
    let family = select_family(&families, "github.copilot").unwrap();
    let ping = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":4}}"#;
    let quota = r#"{"jsonrpc":"2.0","id":2,"result":{"quotaSnapshots":{"premium_interactions":{"isUnlimitedEntitlement":true}}}}"#;
    let answer = read_answer(&family, &(framed_of(ping) + &framed_of(quota))).unwrap();
    assert!(answer.unlimited);
    assert!(answer.rows.is_empty());
    assert!(answer.unreadable.is_empty());
    assert_eq!(answer.billing.as_deref(), Some("off"));
}

#[test]
fn copilot_answer_with_missing_fields_is_unreadable() {
    let families = source_families().unwrap();
    let family = select_family(&families, "github.copilot").unwrap();
    let ping = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":4}}"#;
    let quota =
        r#"{"jsonrpc":"2.0","id":2,"result":{"quotaSnapshots":{"premium_interactions":{}}}}"#;
    let answer = read_answer(&family, &(framed_of(ping) + &framed_of(quota))).unwrap();
    assert!(!answer.unlimited);
    assert!(answer.rows.is_empty());
    assert_eq!(answer.unreadable.len(), 1);
    assert_eq!(answer.unreadable[0].field, "isUnlimitedEntitlement");
}

#[test]
fn review_r2_real_copilot_full_response() {
    let ping = r#"{"jsonrpc": "2.0", "id": 1, "result": {"message": "pong", "timestamp": "2026-12-28T10:21:35.858768936Z", "protocolVersion": 4}}"#;
    let quota = r#"{"jsonrpc": "2.0", "id": 2, "result": {"quotaSnapshots": {"chat": {"isUnlimitedEntitlement": true, "entitlementRequests": 0, "usedRequests": 0, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 100, "hasQuota": true, "tokenBasedBilling": true, "overageEntitlement": 0}, "completions": {"isUnlimitedEntitlement": true, "entitlementRequests": 0, "usedRequests": 0, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 100, "hasQuota": true, "tokenBasedBilling": true, "overageEntitlement": 0}, "premium_interactions": {"isUnlimitedEntitlement": false, "entitlementRequests": 1500, "usedRequests": 1500, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 0, "resetDate": "2027-01-01T00:00:00.000Z", "hasQuota": false, "tokenBasedBilling": true, "overageEntitlement": 0}}}}"#;
    let family = select_family(&source_families().unwrap(), "github.copilot").unwrap();
    let answer = read_answer(&family, &(framed_of(ping) + &framed_of(quota))).unwrap();
    assert!(!answer.unlimited);
    assert!(answer.unreadable.is_empty());
    assert_eq!(answer.billing.as_deref(), Some("off"));
    assert_eq!(answer.rows.len(), 1);
    assert_eq!(answer.rows[0].used_percent, 100.0);
    assert_eq!(answer.rows[0].remaining_percent, 0.0);
    assert_eq!(
        answer.rows[0].resets_at,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1798761600)
    );
}

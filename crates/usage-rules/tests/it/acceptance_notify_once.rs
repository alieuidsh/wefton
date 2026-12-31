use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_usage_rules::notify_once::{
    NotifyOnceKey, NotifyOnceKind, alert_key, budget_exhausted_key, countdown_hours_left,
    countdown_key, notify_once_key,
};

const HOUR: u64 = 3600;

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn now() -> SystemTime {
    at(1_794_218_400)
}

fn reset() -> SystemTime {
    at(1_794_232_800)
}

fn week_later() -> SystemTime {
    reset() + Duration::from_secs(7 * 24 * HOUR)
}

fn fits(key: &str, max: usize) -> bool {
    !key.is_empty()
        && key.len() <= max
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

fn alert(rt: &str, pool: &str, win: &str, r: SystemTime, step: u32) -> String {
    notify_once_key(NotifyOnceKind::Alert, &alert_key(rt, pool, win, r, step))
}

fn count(rt: &str, pool: &str, win: &str, r: SystemTime, h: u64) -> String {
    notify_once_key(
        NotifyOnceKind::Countdown,
        &countdown_key(rt, pool, win, r, h),
    )
}

fn budget(rt: &str, ends: Option<SystemTime>, epoch: u64) -> String {
    notify_once_key(
        NotifyOnceKind::Budget,
        &budget_exhausted_key(rt, ends, epoch),
    )
}

#[test]
fn u11_notify_once_hours_left_4_2h() {
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", n + Duration::from_millis(15120000), n, 5),
        Some(5)
    );
}

#[test]
fn u11_notify_once_hours_left_half_hour() {
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", n + Duration::from_millis(1800000), n, 5),
        Some(1)
    );
}

#[test]
fn u11_notify_once_hours_left_outside() {
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", n + Duration::from_millis(19800000), n, 5),
        None
    );
}

#[test]
fn u11_notify_once_hours_left_reset_passed() {
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", n - Duration::from_secs(HOUR), n, 5),
        None
    );
}

#[test]
fn u11_notify_once_hours_left_five_hour_win() {
    let n = now();
    assert_eq!(
        countdown_hours_left("five_hour", n + Duration::from_millis(7200000), n, 5),
        None
    );
}

#[test]
fn u11_notify_once_hours_left_off() {
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", n + Duration::from_millis(7200000), n, 0),
        None
    );
}

#[test]
fn u11_notify_once_hours_left_edge_5h() {
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", n + Duration::from_millis(18000000), n, 5),
        Some(5)
    );
}

#[test]
fn u11_notify_once_hours_left_edge_reset() {
    let n = now();
    assert_eq!(countdown_hours_left("weekly", n, n, 5), None);
}

#[test]
fn u11_notify_once_hour_buckets_follow_clock() {
    let base = now();
    let reset_at = base + Duration::from_millis(5_500 * 3600);
    let expected = [Some(5), Some(5), Some(4), Some(3), Some(2), Some(1), None];
    let offsets = [1000u64, 1300, 2200, 3200, 4200, 5200, 6000];
    for (off, want) in offsets.iter().zip(expected) {
        let check = base + Duration::from_millis(off * 3600);
        assert_eq!(
            countdown_hours_left("weekly", reset_at, check, 5),
            want,
            "offset {off}"
        );
    }
}

#[test]
fn u11_notify_once_countdown_key_stable() {
    let a = count("runtime.example", "default", "weekly", reset(), 5);
    let b = count("runtime.example", "default", "weekly", reset(), 5);
    assert_eq!(a, b);
    let k = countdown_key("runtime.example", "default", "weekly", reset(), 5);
    assert_eq!(
        k,
        countdown_key("runtime.example", "default", "weekly", reset(), 5)
    );
    assert!(a.starts_with("usage:countdown:"));
    assert_eq!(a.len(), "usage:countdown:".len() + 48);
}

#[test]
fn u11_notify_once_countdown_key_hours() {
    let base = count("r.x", "default", "weekly", reset(), 5);
    let other = count("r.x", "default", "weekly", reset(), 4);
    assert_ne!(base, other);
}

#[test]
fn u11_notify_once_countdown_key_runtime() {
    let base = count("r.x", "default", "weekly", reset(), 5);
    let other = count("r.y", "default", "weekly", reset(), 5);
    assert_ne!(base, other);
}

#[test]
fn u11_notify_once_countdown_key_pool() {
    let base = count("r.x", "default", "weekly", reset(), 5);
    let other = count("r.x", "p2", "weekly", reset(), 5);
    assert_ne!(base, other);
}

#[test]
fn u11_notify_once_countdown_key_window() {
    let base = count("r.x", "default", "weekly", reset(), 5);
    let other = count("r.x", "default", "monthly", reset(), 5);
    assert_ne!(base, other);
}

#[test]
fn u11_notify_once_countdown_key_reset() {
    let base = count("r.x", "default", "weekly", reset(), 5);
    let other = count("r.x", "default", "weekly", week_later(), 5);
    assert_ne!(base, other);
}

#[test]
fn d3_notify_once_alert_key_stable() {
    let a = alert("runtime.example", "default", "weekly", reset(), 90);
    let b = alert("runtime.example", "default", "weekly", reset(), 90);
    assert_eq!(a, b);
    assert_eq!(
        a,
        "usage:runtime.example:default:weekly:2026-11-09T14:00:00.000Z:90"
    );
    let k = alert_key("runtime.example", "default", "weekly", reset(), 90);
    assert_eq!(
        k,
        alert_key("runtime.example", "default", "weekly", reset(), 90)
    );
}

#[test]
fn d3_notify_once_alert_key_step() {
    let base = alert("r.x", "default", "weekly", reset(), 30);
    let other = alert("r.x", "default", "weekly", reset(), 90);
    assert_ne!(base, other);
}

#[test]
fn d3_notify_once_alert_key_reset() {
    let base = alert("r.x", "default", "weekly", reset(), 30);
    let other = alert("r.x", "default", "weekly", week_later(), 30);
    assert_ne!(base, other);
}

#[test]
fn d3_notify_once_alert_key_window() {
    let base = alert("r.x", "default", "weekly", reset(), 30);
    let other = alert("r.x", "default", "five_hour", reset(), 30);
    assert_ne!(base, other);
}

#[test]
fn d3_notify_once_alert_key_pool() {
    let base = alert("r.x", "default", "weekly", reset(), 30);
    let other = alert("r.x", "p2", "weekly", reset(), 30);
    assert_ne!(base, other);
}

#[test]
fn d3_notify_once_key_spaced_pool_fits() {
    let key = alert("runtime.example", "pool with spaces", "weekly", reset(), 30);
    assert!(fits(&key, 89), "{key}");
    assert!(key.starts_with("usage:"));
    assert_eq!(key.len(), "usage:".len() + 48);
}

#[test]
fn d3_notify_once_key_long_pool_fits() {
    let pool = "pool-".repeat(30);
    let key = count("runtime.example", &pool, "weekly", reset(), 1);
    assert!(fits(&key, 89), "{key}");
    let long_alert = alert("runtime.example", &pool, "weekly", reset(), 1);
    assert!(fits(&long_alert, 89), "{long_alert}");
}

#[test]
fn d3_notify_once_budget_key_same_window() {
    let ends = at(1_794_300_000);
    let a = budget("openai.codex", Some(ends), 0);
    assert_eq!(a, budget("openai.codex", Some(ends), 5));
    assert_eq!(a, "budget-exhausted:openai.codex:2026-11-10T08:40:00.000Z");
}

#[test]
fn d3_notify_once_budget_key_next_window() {
    let ends = at(1_794_300_000);
    let next = ends + Duration::from_secs(HOUR);
    assert_ne!(
        budget("openai.codex", Some(ends), 0),
        budget("openai.codex", Some(next), 0)
    );
}

#[test]
fn d3_notify_once_budget_key_epoch() {
    let e0 = budget("openai.codex", None, 0);
    let e1 = budget("openai.codex", None, 1);
    assert_ne!(e0, e1);
    assert_eq!(e1, budget("openai.codex", None, 1));
    assert_eq!(e1, "budget-exhausted:openai.codex:epoch-1");
}

#[test]
fn d3_notify_once_budget_key_runtime() {
    let ends = at(1_794_300_000);
    assert_ne!(
        budget("example.secondary", Some(ends), 2),
        budget("openai.codex", Some(ends), 2)
    );
}

#[test]
fn extra_notify_once_hash_known_shape() {
    let key = NotifyOnceKey {
        scope: vec!["r".to_string(), "p".to_string()],
        window: "weekly".to_string(),
        bucket: "2026-11-09T14:00:00.000Z:1".to_string(),
    };
    let text = notify_once_key(NotifyOnceKind::Countdown, &key);
    assert_eq!(
        text,
        "usage:countdown:2cacb413e96eb93bcd3ce7dd85000f04361fa81eb9c18d3d"
    );
    assert!(text[16..].chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(text, notify_once_key(NotifyOnceKind::Alert, &key));
}

#[test]
fn extra_notify_once_monthly_counts_down() {
    let n = now();
    let r = n + Duration::from_secs(2 * HOUR);
    assert_eq!(countdown_hours_left("monthly", r, n, 5), Some(2));
    assert_eq!(countdown_hours_left("model_weekly", r, n, 5), Some(2));
}

#[test]
fn extra_notify_once_text_edges_render() {
    assert_eq!(
        alert("", "", "", reset(), 30),
        "usage::::2026-11-09T14:00:00.000Z:30"
    );
    assert_eq!(
        count("", "", "", reset(), 1),
        "usage:countdown:884a973308fd69ed6d2cffd356427df33859469c9263a885"
    );
    assert_eq!(
        alert("   ", "   ", "   ", reset(), 30),
        "usage:d818c59e26bc26df61e71eca3f10fb265517f88c80d02eab"
    );
    assert_eq!(
        alert("é-ü", "é-ü", "é-ü", reset(), 30),
        "usage:7d94baf80633c68038f94dc38c2722540ec00b0dc674fd59"
    );
    for text in ["", "   ", "é-ü"] {
        let c = count(text, text, text, reset(), 1);
        assert_eq!(c.len(), "usage:countdown:".len() + 48);
        assert!(c.starts_with("usage:countdown:"));
        let b = budget(text, None, 1);
        assert_eq!(b, format!("budget-exhausted:{text}:epoch-1"));
    }
    assert_eq!(
        count("é-ü", "é-ü", "é-ü", reset(), 1),
        "usage:countdown:c82eeac0dfa17d2e64a38a2ab7a567f1a659cd37fe63f560"
    );
    assert_eq!(
        count("é-ü", "p", "weekly", reset(), 1),
        "usage:countdown:3f2b7e2ea1f30d3992828a4745da1d4b8907b08bb33ba3e8"
    );
    assert_eq!(
        count("r", "é-ü", "weekly", reset(), 1),
        "usage:countdown:7bcea033b64a78bdfff401f707c0f145e69fa96eabf59d92"
    );
    assert_eq!(
        count("   ", "   ", "   ", reset(), 1),
        "usage:countdown:07a8d58a316bb6f83fcf53d3b71af4d17b9e4e97886603c6"
    );
    assert_eq!(countdown_hours_left("", reset(), now(), 5), None);
    let n = now();
    assert_eq!(
        countdown_hours_left(" ", n + Duration::from_secs(7200), n, 5),
        None
    );
    assert_eq!(
        countdown_hours_left("é-ü", n + Duration::from_secs(7200), n, 5),
        None
    );
}

#[test]
fn extra_notify_once_numeric_edges() {
    assert!(alert("r.x", "p", "weekly", reset(), 0).ends_with(":0"));
    assert!(alert("r.x", "p", "weekly", reset(), u32::MAX).ends_with(":4294967295"));
    assert_ne!(
        count("r.x", "p", "weekly", reset(), 0),
        count("r.x", "p", "weekly", reset(), 1)
    );
    assert_eq!(budget("r.x", None, 0), "budget-exhausted:r.x:epoch-0");
    let pre = UNIX_EPOCH - Duration::from_millis(1);
    assert_eq!(
        budget("r", Some(pre), 0),
        "budget-exhausted:r:1969-12-31T23:59:59.999Z"
    );
    assert!(alert("r", "p", "weekly", pre, 1).contains("1969-12-31T23:59:59.999Z"));
    assert_eq!(
        count("r", "p", "weekly", pre, 2),
        "usage:countdown:1935f4c6516e806057d40fe8ccaba4ed5c0441a886eea4aa"
    );
    assert_eq!(
        countdown_hours_left("weekly", UNIX_EPOCH + Duration::from_secs(7200), pre, 5),
        Some(3)
    );
    assert_eq!(
        countdown_hours_left(
            "weekly",
            UNIX_EPOCH + Duration::from_millis(1),
            UNIX_EPOCH,
            5
        ),
        Some(1)
    );
    assert_eq!(
        countdown_hours_left(
            "weekly",
            UNIX_EPOCH + Duration::from_secs(5 * HOUR) + Duration::from_millis(1),
            UNIX_EPOCH,
            5
        ),
        None
    );
    let sub_ms_pre = UNIX_EPOCH - Duration::from_nanos(100);
    assert_eq!(
        budget("r", Some(sub_ms_pre), 0),
        "budget-exhausted:r:1969-12-31T23:59:59.999Z"
    );
    assert_eq!(
        countdown_hours_left(
            "weekly",
            UNIX_EPOCH + Duration::from_nanos(100),
            UNIX_EPOCH,
            5
        ),
        None
    );
    assert_eq!(
        countdown_hours_left(
            "weekly",
            UNIX_EPOCH + Duration::from_secs(5 * HOUR) + Duration::from_nanos(100),
            UNIX_EPOCH,
            5
        ),
        Some(5)
    );
    assert_eq!(
        budget("r.x", None, u64::MAX),
        "budget-exhausted:r.x:epoch-18446744073709551615"
    );
    let n = now();
    assert_eq!(
        countdown_hours_left("weekly", reset(), n, u64::MAX),
        Some(4)
    );
    assert_eq!(
        countdown_hours_left("weekly", n + Duration::from_secs(7200), n, u64::MAX),
        Some(2)
    );
}

#[test]
fn extra_notify_once_short_key_shapes() {
    let unicode_scope = NotifyOnceKey {
        scope: vec!["é-ü".to_string(), "p".to_string()],
        window: "weekly".to_string(),
        bucket: "2026-11-09T14:00:00.000Z:1".to_string(),
    };
    assert_eq!(
        notify_once_key(NotifyOnceKind::Countdown, &unicode_scope),
        "usage:countdown:3f2b7e2ea1f30d3992828a4745da1d4b8907b08bb33ba3e8"
    );
    let key = NotifyOnceKey {
        scope: Vec::new(),
        window: String::new(),
        bucket: String::new(),
    };
    for kind in [
        NotifyOnceKind::Alert,
        NotifyOnceKind::Countdown,
        NotifyOnceKind::Budget,
    ] {
        assert!(!notify_once_key(kind, &key).is_empty());
    }
    let dup = NotifyOnceKey {
        scope: vec!["dup".to_string(), "dup".to_string()],
        window: "weekly".to_string(),
        bucket: "2026-11-09T14:00:00.000Z:1".to_string(),
    };
    let once = notify_once_key(NotifyOnceKind::Countdown, &dup);
    assert_eq!(once, notify_once_key(NotifyOnceKind::Countdown, &dup));
    let spaced = NotifyOnceKey {
        scope: vec!["r".to_string(), "p".to_string()],
        window: "   ".to_string(),
        bucket: "2026-11-09T14:00:00.000Z:1".to_string(),
    };
    assert_eq!(
        notify_once_key(NotifyOnceKind::Countdown, &spaced),
        "usage:countdown:db333d5a7d6bb01874a8b13e77ceda42ec1edc853e6726e4"
    );
    let win = NotifyOnceKey {
        scope: vec!["r".to_string(), "p".to_string()],
        window: "é-ü".to_string(),
        bucket: "2026-11-09T14:00:00.000Z:1".to_string(),
    };
    assert_eq!(
        notify_once_key(NotifyOnceKind::Countdown, &win),
        "usage:countdown:cd2ff314c8ba5b01d2eb59b5630ac6ca92739bd074e5fca3"
    );
    let bucket = NotifyOnceKey {
        scope: vec!["r".to_string(), "p".to_string()],
        window: "weekly".to_string(),
        bucket: "   :1".to_string(),
    };
    assert_eq!(
        notify_once_key(NotifyOnceKind::Countdown, &bucket),
        "usage:countdown:867d12e1842b5c146d961cd9d5827654d705d99f13d38e58"
    );
    let bucket_utf8 = NotifyOnceKey {
        scope: vec!["r".to_string(), "p".to_string()],
        window: "weekly".to_string(),
        bucket: "é-ü:1".to_string(),
    };
    assert_eq!(
        notify_once_key(NotifyOnceKind::Countdown, &bucket_utf8),
        "usage:countdown:d971b63aa58c14c90579ff2bf049b0c690cd445ee4725951"
    );
}

#[test]
fn extra_notify_once_plain_length_boundary() {
    for field in 0..4 {
        for length in [88, 89, 90] {
            let mut key = alert_key("r", "p", "w", reset(), 30);
            let base = "usage:r:p:w:2026-11-09T14:00:00.000Z:30".len();
            let padding = "x".repeat(length - base);
            match field {
                0 => key.scope[0].push_str(&padding),
                1 => key.scope[1].push_str(&padding),
                2 => key.window.push_str(&padding),
                _ => key.bucket.insert_str(0, &padding),
            }
            let plain = format!(
                "usage:{}:{}:{}:{}",
                key.scope[0], key.scope[1], key.window, key.bucket
            );
            assert_eq!(plain.len(), length);
            let rendered = notify_once_key(NotifyOnceKind::Alert, &key);
            if length <= 89 {
                assert_eq!(rendered, plain);
            } else {
                assert_eq!(rendered.len(), 54);
                assert!(rendered.starts_with("usage:"));
                assert!(
                    rendered[6..]
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                );
            }
            if field < 3 {
                let from_alert = alert_key(&key.scope[0], &key.scope[1], &key.window, reset(), 30);
                assert_eq!(
                    notify_once_key(NotifyOnceKind::Alert, &from_alert),
                    rendered
                );
            }
        }
    }
}

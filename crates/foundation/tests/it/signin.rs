use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::redact::{
    HeldValueRegistry, held_value_registry, register_held_value, unregister_held_value,
};
use wefton_foundation::signin_record_value::{sanitize_signin_record, signin_record_text};
use wefton_foundation::signin_redact::{
    EffectiveSigninDestination, SigninAddressRule, SigninQueryRule, SigninRedactionPolicy,
    SigninScreenChallenge, ValidatedSigninAddress, finish_signin_redaction, signin_address_text,
    signin_challenge_visible, signin_redact, signin_redact_chunk, signin_redaction_stream,
    signin_screen_text, trusted_signin_log_path, trusted_signin_log_path_value,
    validate_signin_address,
};

const UUID: &str = "3f2a9c1e-0b4d-4e8a-9f00-123456789abc";
const DEVICE: &str = "https://auth.example.test/oauth/device?user_code=ABCD-EFGH";
const ADDRESS_REFUSED: &str = "sign-in address is not on the configured allowlist";
const PATH_REFUSED: &str =
    "sign-in log path must be a check-<UUID>.log file directly inside the trusted log root";
const CUT: &str = " [line truncated]";
const SHOWN: &str = "enter the code shown";
const CODE: &str = "ABCD-EFGH";

fn policy() -> SigninRedactionPolicy {
    SigninRedactionPolicy {
        trusted_log_paths: Vec::new(),
    }
}

fn trusting(paths: &[&Path], root: &Path) -> SigninRedactionPolicy {
    let trusted = paths.iter().map(|p| trusted_signin_log_path(p, root));
    SigninRedactionPolicy {
        trusted_log_paths: trusted.map(|t| t.expect("trusted fixture path")).collect(),
    }
}

fn red(text: &str) -> String {
    signin_redact(text, &policy(), &held_value_registry())
}

fn record(text: &str, policy: &SigninRedactionPolicy, held: &HeldValueRegistry) -> String {
    signin_record_text(&sanitize_signin_record(text, policy, held)).to_string()
}

fn q(name: &str, pattern: &str) -> SigninQueryRule {
    SigninQueryRule {
        name: name.to_string(),
        pattern: pattern.to_string(),
    }
}

fn rule() -> SigninAddressRule {
    SigninAddressRule {
        hosts: vec!["auth.example.test".to_string()],
        paths: vec!["/oauth/device".to_string(), "/oauth/device/".to_string()],
        query: vec![q("user_code", "^[A-Z0-9-]{4,16}$")],
        query_extra: Vec::new(),
    }
}

fn rule_with(change: impl FnOnce(&mut SigninAddressRule)) -> SigninAddressRule {
    let mut r = rule();
    change(&mut r);
    r
}

fn rule_pattern(pattern: &str) -> SigninAddressRule {
    rule_with(|r| r.query = vec![q("user_code", pattern)])
}

fn tty(input_is_tty: bool, output_is_tty: bool) -> EffectiveSigninDestination {
    EffectiveSigninDestination {
        input_is_tty,
        output_is_tty,
    }
}

fn code_only(code: &str) -> SigninScreenChallenge {
    SigninScreenChallenge {
        user_code: Some(code.to_string()),
        address: None,
    }
}

fn screen(text: &str, challenge: &SigninScreenChallenge, d: &EffectiveSigninDestination) -> String {
    signin_screen_text(text, challenge, d, &policy(), &held_value_registry())
}

fn pieces(
    chunks: &[&str],
    policy: &SigninRedactionPolicy,
    held: &HeldValueRegistry,
) -> Vec<String> {
    let mut stream = signin_redaction_stream();
    let mut out: Vec<String> = chunks
        .iter()
        .map(|chunk| signin_redact_chunk(&mut stream, chunk, policy, held))
        .collect();
    out.push(finish_signin_redaction(stream, policy, held));
    out
}

fn chunked(chunks: &[&str]) -> Vec<String> {
    pieces(chunks, &policy(), &held_value_registry())
}

fn validated(url: &str, rules: &[SigninAddressRule]) -> ValidatedSigninAddress {
    match validate_signin_address(url, rules) {
        Ok(a) => a,
        Err(e) => panic!("refused: {}", e.message),
    }
}

fn accepted(url: &str, rules: &[SigninAddressRule]) -> String {
    signin_address_text(&validated(url, rules)).to_string()
}

fn refusal(url: &str, rules: &[SigninAddressRule]) -> (ErrorCode, String) {
    let error = validate_signin_address(url, rules).expect_err("refused");
    (error.code, error.message)
}

fn refused() -> (ErrorCode, String) {
    (ErrorCode::InvalidInput, ADDRESS_REFUSED.to_string())
}

fn path_refusal(path: &Path, root: &Path) -> (ErrorCode, String) {
    let error = trusted_signin_log_path(path, root).expect_err("refused");
    (error.code, error.message)
}

fn path_refused() -> (ErrorCode, String) {
    (ErrorCode::InvalidInput, PATH_REFUSED.to_string())
}

fn trusted_value(path: &Path, root: &Path) -> PathBuf {
    let trusted = trusted_signin_log_path(path, root).expect("trusted");
    trusted_signin_log_path_value(&trusted).to_path_buf()
}

fn log_name() -> String {
    format!("check-{UUID}.log")
}

fn a26_root() -> PathBuf {
    std::env::temp_dir().join("wefton signin code=a26")
}

fn untrusted(text: &str) -> String {
    let value = format!("code=a26{MAIN_SEPARATOR}{}", log_name());
    text.replace(&value, "code=***")
}

#[test]
fn w224a_query_quote_split_across_chunks() {
    let first = "open https://example.test/callback?unfamiliar='sec";
    let out = chunked(&[first, "ret-value' now"]);
    let all = out.concat();
    assert_eq!(all, "open https://example.test/callback[query removed] now");
    assert!(all.contains("https://example.test/callback[query removed]"));
    assert!(!all.contains("secret-value") && !all.contains("unfamiliar"));
    let leaked = out.iter().any(|p| p.contains("sec") || p.contains("value"));
    assert!(!leaked);
}

#[test]
fn w224a_fragment_replaced_by_marker() {
    let out = red("see https://example.test/cb#access_token=abc123 end");
    assert_eq!(out, "see https://example.test/cb[query removed] end");
    assert_eq!(out.matches("[query removed]").count(), 1);
    assert!(!out.contains("abc123"));
}

#[test]
fn w224a_query_and_fragment_one_marker() {
    let out = red("go https://example.test/cb?a=1#b=2");
    assert_eq!(out, "go https://example.test/cb[query removed]");
    assert_eq!(out.matches("[query removed]").count(), 1);
    assert!(!out.contains("a=1") && !out.contains("b=2"));
}

#[test]
fn w224a_url_without_query_kept() {
    let text = "visit https://example.test/device/path now";
    assert_eq!(red(text), text);
}

#[test]
fn w224b_code_label_grant_removed() {
    let out = red("image preparation failed: invalid_grant code: synthetic-grant-7Q");
    assert_eq!(out, "image preparation failed: invalid_grant code: ***");
    assert!(out.contains("invalid_grant") && !out.contains("synthetic-grant-7Q"));
}

#[test]
fn w224b_extra_credential_shapes_removed() {
    let shapes = "AIzaSyB0123456789abcd gsk_0123456789abcdef xai-0123456789abcdef \
                  hf_0123456789abcdefgh npm_0123456789abcdefg";
    for shape in shapes.split(' ').filter(|s| !s.is_empty()) {
        let out = red(&format!("value {shape} end"));
        assert_eq!(out, "value *** end", "shape {shape}");
        assert!(out.contains("value ") && out.contains(" end") && !out.contains(shape));
    }
}

#[test]
fn w224b_unlabelled_held_secret_removed() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Config-Secret-Value-7");
    let text = "using Config-Secret-Value-7 now";
    assert_eq!(signin_redact(text, &policy(), &held), "using *** now");
    let sanitized = sanitize_signin_record(text, &policy(), &held);
    assert_eq!(signin_record_text(&sanitized), "using *** now");
    assert!(!signin_record_text(&sanitized).contains("Config-Secret-Value-7"));
}

#[test]
fn w224b_screen_shows_user_code_on_tty() {
    let out = screen(SHOWN, &code_only(CODE), &tty(true, true));
    assert_eq!(out, "enter the code shown\nABCD-EFGH");
    assert!(out.contains("ABCD-EFGH"));
}

#[test]
fn w224b_recording_drops_user_code() {
    let (p, empty) = (policy(), held_value_registry());
    let sanitized = sanitize_signin_record("enter code: ABCD-EFGH", &p, &empty);
    assert_eq!(signin_record_text(&sanitized), "enter code: ***");
    assert!(!signin_record_text(&sanitized).contains("ABCD-EFGH"));
}

#[test]
fn w224b_screen_shows_validated_address_on_tty() {
    let a = validated(DEVICE, &[rule()]);
    assert_eq!(signin_address_text(&a), DEVICE);
    let challenge = SigninScreenChallenge {
        user_code: None,
        address: Some(a),
    };
    let out = screen("open the link", &challenge, &tty(true, true));
    assert_eq!(out, format!("open the link\n{DEVICE}"));
    assert!(out.contains(DEVICE));
}

#[test]
fn w224_kept_b_device_path_without_slash() {
    assert_eq!(accepted(DEVICE, &[rule()]), DEVICE);
}

#[test]
fn w224_kept_b_device_path_with_slash() {
    let url = "https://auth.example.test/oauth/device/?user_code=ABCD-EFGH";
    assert_eq!(accepted(url, &[rule()]), url);
}

#[test]
fn w224b_address_accepts_query_extra_key() {
    let extra = rule_with(|r| r.query_extra = vec![q("uuid", "^[A-Za-z0-9_-]+$")]);
    let url = "https://auth.example.test/oauth/device?user_code=ABCD-EFGH&uuid=abc_1";
    assert_eq!(accepted(url, &[extra]), url);
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_http() {
    let url = "http://auth.example.test/oauth/device?user_code=ABCD-EFGH";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_other_host() {
    let url = "https://evil.example.test/oauth/device?user_code=ABCD-EFGH";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_other_path() {
    let url = "https://auth.example.test/oauth/devices?user_code=ABCD-EFGH";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_unknown_query_key() {
    let url = "https://auth.example.test/oauth/device?user_code=ABCD-EFGH&next=x";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_value_pattern_mismatch() {
    let url = "https://auth.example.test/oauth/device?user_code=abc";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_repeated_query_key() {
    let url = "https://auth.example.test/oauth/device?user_code=ABCD-EFGH&user_code=WXYZ-1234";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_fragment() {
    let url = "https://auth.example.test/oauth/device?user_code=ABCD-EFGH#x";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_userinfo() {
    let url = "https://u:p@auth.example.test/oauth/device?user_code=ABCD-EFGH";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224b_address_rejects_port() {
    let url = "https://auth.example.test:8443/oauth/device?user_code=ABCD-EFGH";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn edge_address_default_port_and_encoded_query() {
    assert_eq!(
        accepted(
            "https://auth.example.test:443/oauth/device?user_code=ABCD-EFGH",
            &[rule()]
        ),
        "https://auth.example.test/oauth/device?user_code=ABCD-EFGH"
    );
    assert_eq!(
        accepted(
            "https://auth.example.test/oauth/device?user_code=ABCD%2DEFGH",
            &[rule()]
        ),
        "https://auth.example.test/oauth/device?user_code=ABCD%2DEFGH"
    );
    let url = "https://auth.example.test:8443/oauth/device?user_code=ABCD-EFGH";
    assert_eq!(refusal(url, &[rule()]), refused());
}

#[test]
fn w224d_tty_output_shows_code_under_non_tty_stdout() {
    let destination = tty(true, true);
    assert!(signin_challenge_visible(&destination));
    let out = screen(SHOWN, &code_only(CODE), &destination);
    assert_eq!(out, "enter the code shown\nABCD-EFGH");
}

#[test]
fn w224d_redirected_output_hides_code() {
    let destination = tty(true, false);
    assert!(!signin_challenge_visible(&destination));
    let out = screen(SHOWN, &code_only(CODE), &destination);
    assert_eq!(out, "enter the code shown");
    assert!(!out.contains("ABCD-EFGH"));
}

#[test]
fn w224d_output_capability_decides() {
    assert!(signin_challenge_visible(&tty(false, true)));
    assert!(!signin_challenge_visible(&tty(false, false)));
}

#[test]
fn w224e_trusted_log_path_preserved() {
    let root = a26_root();
    let p = root.join(log_name());
    let trusted = trusted_signin_log_path(&p, &root).expect("trusted path");
    assert_eq!(trusted_signin_log_path_value(&trusted), p.as_path());
    let text = format!("discovery failed, log: {}", p.display());
    let (trust, empty) = (trusting(&[&p], &root), held_value_registry());
    assert_eq!(signin_redact(&text, &trust, &empty), text);
    let masked = red(&text);
    assert_eq!(masked, untrusted(&text));
    assert!(masked.ends_with("code=***") && !masked.contains(&log_name()));
}

#[test]
fn w224e_path_outside_root_refused() {
    let root = a26_root();
    let p = root.join("..").join("other").join(log_name());
    assert!(p.to_string_lossy().starts_with(&*root.to_string_lossy()));
    assert_eq!(path_refusal(&p, &root), path_refused());
}

#[test]
fn w224e_non_check_basename_refused() {
    let root = a26_root();
    assert_eq!(path_refusal(&root.join("notes.log"), &root), path_refused());
}

#[test]
fn w224e_root_with_space_and_cjk_accepted() {
    let root = std::env::temp_dir().join("登入 logs");
    let p = root.join(log_name());
    let trusted = trusted_signin_log_path(&p, &root).expect("trusted CJK path");
    assert_eq!(trusted_signin_log_path_value(&trusted), p.as_path());
    let text = format!("discovery failed, log: {}", p.display());
    let (trust, empty) = (trusting(&[&p], &root), held_value_registry());
    assert_eq!(signin_redact(&text, &trust, &empty), text);
}

#[test]
fn w224f_zh_tw_prose_byte_identical() {
    let text = "請開啟 https://example.test/docs/api。預設關閉。";
    assert_eq!(red(text).as_bytes(), text.as_bytes());
}

#[test]
fn w224f_untrusted_query_reduced_in_cjk_prose() {
    let out = red("說明 https://example.test/p?x=1。結束");
    assert_eq!(out, "說明 https://example.test/p[query removed]。結束");
    assert!(!out.contains("x=1"));
}

#[test]
fn rf3_code_split_across_three_chunks() {
    let out = chunked(&["{\"msg\":\"auth co", "de=synthetic-gr", "ant-9\\\" end\"}"]);
    let leaked = out
        .iter()
        .any(|p| p.contains("synthetic-gr") || p.contains("ant-9"));
    assert!(!leaked);
    let all = out.concat();
    assert_eq!(all, "{\"msg\":\"auth code=***\\\" end\"}");
    assert!(!all.contains("synthetic-grant-9"));
}

#[test]
fn s13b_line_over_64kb_truncated() {
    let line = "a".repeat(65536) + &"b".repeat(4464);
    assert_eq!(line.len(), 70000);
    let chunks: Vec<&str> = (0..70).map(|k| &line[k * 1000..(k + 1) * 1000]).collect();
    let all = chunked(&chunks).concat();
    assert_eq!(all, "a".repeat(65536) + CUT);
    assert_eq!(all.matches("[line truncated]").count(), 1);
    assert!(!all.contains('b'));
}

#[test]
fn w224c_record_equals_signin_redact() {
    let t = "open https://example.test/cb?code=abc";
    let (p, held) = (policy(), held_value_registry());
    let sanitized = sanitize_signin_record(t, &p, &held);
    assert_eq!(signin_record_text(&sanitized), signin_redact(t, &p, &held));
    let expected = "open https://example.test/cb[query removed]";
    assert_eq!(signin_record_text(&sanitized), expected);
}

#[test]
fn edge_log_path_refusals() {
    let root = a26_root();
    let named = |name: String| root.join(name);
    let fullwidth = format!("check-{}.log", UUID.replacen('3', "３", 1));
    let refused_paths = [
        PathBuf::new(),
        PathBuf::from("   "),
        root.join("sub").join(log_name()),
        named("check-not-a-uuid.log".to_string()),
        named(fullwidth),
        named(format!("check-{}.log", &UUID[..35])),
        named(format!("check-{UUID}0.log")),
    ];
    for p in refused_paths {
        assert_eq!(path_refusal(&p, &root), path_refused(), "{}", p.display());
    }
}

#[test]
fn edge_log_path_bound_and_separators() {
    let root = a26_root();
    assert_eq!(UUID.rsplit('-').next().map(str::len), Some(12));
    let p = root.join(log_name());
    assert_eq!(trusted_value(&p, &root), p);
    let doubled = PathBuf::from(format!("{}//{}", root.display(), log_name()));
    assert_eq!(trusted_value(&doubled, &root), doubled);
}

#[test]
fn edge_log_root_cases() {
    let root = a26_root();
    let p = root.join(log_name());
    assert_eq!(path_refusal(&p, Path::new("")), path_refused());
    assert_eq!(path_refusal(&p, &p), path_refused());
    let blank = Path::new("   ").join(log_name());
    assert_eq!(trusted_value(&blank, Path::new("   ")), blank);
    for spelling in ["/", "//"] {
        let r = PathBuf::from(format!("{}{spelling}", root.display()));
        assert_eq!(trusted_value(&p, &r), p);
    }
}

#[test]
fn edge_address_url_cases() {
    assert_eq!(refusal("", &[rule()]), refused());
    assert_eq!(refusal("   ", &[rule()]), refused());
    let bare = "https://auth.example.test/oauth/device";
    assert_eq!(accepted(bare, &[rule()]), bare);
    let url = |code: &str| format!("https://auth.example.test/oauth/device?user_code={code}");
    let (below, at, above) = (
        url("ABCDEFGHIJKLMNO"),
        url("ABCDEFGHIJKLMNOP"),
        url("ABCDEFGHIJKLMNOPQ"),
    );
    assert_eq!(accepted(&below, &[rule()]), below);
    assert_eq!(accepted(&at, &[rule()]), at);
    assert_eq!(refusal(&above, &[rule()]), refused());
    let cyrillic = "https://аuth.example.test/oauth/device?user_code=ABCD-EFGH";
    assert_eq!(refusal(cyrillic, &[rule()]), refused());
}

#[test]
fn edge_address_rules_cases() {
    assert_eq!(refusal(DEVICE, &[]), refused());
    assert_eq!(accepted(DEVICE, &[rule_pattern("")]), DEVICE);
    let blank = rule_with(|r| r.hosts = vec!["   ".to_string()]);
    assert_eq!(refusal(DEVICE, &[blank]), refused());
    let keyless = rule_with(|r| r.query = Vec::new());
    assert_eq!(refusal(DEVICE, &[keyless]), refused());
    assert_eq!(refusal(DEVICE, &[rule_pattern("^[A-Z0-9-")]), refused());
    assert_eq!(refusal(DEVICE, &[rule_pattern("^[登入]+$")]), refused());
    assert_eq!(accepted(DEVICE, &[rule(), rule()]), DEVICE);
    let other = rule_with(|r| r.hosts = vec!["other.example.test".to_string()]);
    assert_eq!(accepted(DEVICE, &[other, rule()]), DEVICE);
    let alt = rule_pattern("^(?:ABCD|WXYZ)-[A-Z]{4}$");
    assert_eq!(accepted(DEVICE, &[alt]), DEVICE);
}

const TEXT_CASES: &str = "\
at https://example.test?x=1 ok => at https://example.test[query removed] ok
https://example.test/cb?unknown=1 => https://example.test/cb[query removed]
see https://u:pw@example.test:8443/p/q end => see https://example.test/p/q end
a https://x.test/p?k=1 b https://y.test/q#f c => a https://x.test/p[query removed] b https://y.test/q[query removed] c";

#[test]
fn edge_redact_text_cases() {
    assert_eq!(red(""), "");
    assert_eq!(red("   "), "   ");
    for case in TEXT_CASES.lines() {
        let (text, expected) = case.split_once(" => ").expect("case line");
        assert_eq!(red(text), expected, "{text}");
    }
    let two = "one ?a=1\ntwo https://x.test/?b=2";
    assert_eq!(red(two), "one ?a=1\ntwo https://x.test/[query removed]");
}

#[test]
fn edge_line_bound_below_at_above() {
    let (p, held) = (policy(), held_value_registry());
    let a = |n: usize| "a".repeat(n);
    for (len, expected) in [
        (65535, a(65535)),
        (65536, a(65536)),
        (65537, a(65536) + CUT),
    ] {
        let line = a(len);
        assert_eq!(red(&line), expected, "{len}");
        let next = format!("{expected}\nnext");
        assert_eq!(record(&format!("{line}\nnext"), &p, &held), next);
        let streamed = chunked(&[&line[..len / 2], &line[len / 2..], "\nnext"]);
        assert_eq!(streamed.concat(), next, "{len}");
        assert_eq!(screen(&line, &no_challenge(), &tty(true, true)), expected);
    }
    assert_eq!(red(&(a(65535) + "登")), a(65535) + CUT);
}

fn policy_cases() -> Vec<(&'static str, SigninRedactionPolicy, String, String)> {
    let root = a26_root();
    let p = root.join(log_name());
    let text = format!("log: {}", p.display());
    let cjk_root = std::env::temp_dir().join("登入 code=1");
    let cjk = cjk_root.join(log_name());
    let cjk_text = format!("log: {}", cjk.display());
    let masked = untrusted(&text);
    vec![
        ("1b", policy(), text.clone(), masked),
        (
            "5c",
            trusting(&[&cjk], &cjk_root),
            cjk_text.clone(),
            cjk_text,
        ),
        ("6", trusting(&[&p, &p], &root), text.clone(), text.clone()),
        ("8", trusting(&[&p], &root), text.clone(), text),
    ]
}

fn held_cases() -> Vec<(&'static str, HeldValueRegistry, &'static str, &'static str)> {
    let with = |values: &[&str]| {
        let mut held = held_value_registry();
        for value in values {
            register_held_value(&mut held, value);
        }
        held
    };
    let mut gone = held_value_registry();
    let slot = register_held_value(&mut gone, "Held-Secret-2");
    unregister_held_value(&mut gone, slot);
    let (one, two) = ("a Held-Secret-1 b", "a Held-Secret-2 b");
    vec![
        ("1a", with(&[""]), one, one),
        ("1b", held_value_registry(), one, one),
        ("1c", with(&["   "]), "a   b", "a***b"),
        ("3c", gone, two, two),
        ("5c", with(&["登入密碼值"]), "a 登入密碼值 c", "a *** c"),
        (
            "6",
            with(&["Held-Secret-1", "Held-Secret-1"]),
            one,
            "a *** b",
        ),
        ("8", with(&["Held-Secret-1"]), one, "a *** b"),
    ]
}

fn no_challenge() -> SigninScreenChallenge {
    SigninScreenChallenge {
        user_code: None,
        address: None,
    }
}

fn every_route(text: &str, p: &SigninRedactionPolicy, held: &HeldValueRegistry) -> Vec<String> {
    let mid = (0..=text.len() / 2)
        .rev()
        .find(|k| text.is_char_boundary(*k));
    let (first, second) = text.split_at(mid.unwrap_or(0));
    let streamed = pieces(&[first, second], p, held).concat();
    let shown = signin_screen_text(text, &no_challenge(), &tty(true, true), p, held);
    vec![
        signin_redact(text, p, held),
        record(text, p, held),
        streamed,
        shown,
    ]
}

#[test]
fn edge_policy_classes_every_route() {
    let held = held_value_registry();
    for (class, p, text, expected) in policy_cases() {
        assert_eq!(every_route(&text, &p, &held), vec![expected; 4], "{class}");
    }
}

#[test]
fn edge_held_classes_every_route() {
    for (class, held, text, expected) in held_cases() {
        let routes = every_route(text, &policy(), &held);
        assert_eq!(routes, vec![expected.to_string(); 4], "{class}");
    }
}

#[test]
fn edge_trusted_path_inside_url() {
    let root = std::env::temp_dir().join("wefton-a26-url");
    let in_url = root.join(log_name());
    let text = format!("cb https://x.test/cb?log={}&state=x end", in_url.display());
    let trusted = trusting(&[&in_url], &root);
    let expected = "cb https://x.test/cb[query removed] end";
    assert_eq!(
        every_route(&text, &trusted, &held_value_registry()),
        vec![expected; 4]
    );
}

#[test]
fn edge_stream_lifecycle() {
    let (p, held) = (policy(), held_value_registry());
    assert_eq!(
        finish_signin_redaction(signin_redaction_stream(), &p, &held),
        ""
    );
    let mut stream = signin_redaction_stream();
    let mut feed = |chunk: &str| signin_redact_chunk(&mut stream, chunk, &p, &held);
    assert_eq!(feed(""), "");
    assert_eq!(feed("one "), "");
    assert_eq!(feed("two\nthree"), "one two\n");
    assert_eq!(feed(" https://x.test/a?k=v"), "");
    let rest = finish_signin_redaction(stream, &p, &held);
    assert_eq!(rest, "three https://x.test/a[query removed]");
    let mut long = signin_redaction_stream();
    let cut = signin_redact_chunk(&mut long, &"a".repeat(65537), &p, &held);
    assert_eq!(cut, "a".repeat(65536) + CUT);
    assert_eq!(signin_redact_chunk(&mut long, "dropped", &p, &held), "");
    assert_eq!(finish_signin_redaction(long, &p, &held), "");
}

#[test]
fn edge_chunk_text_cases() {
    assert_eq!(chunked(&["   ", "  "]), vec!["", "", "     "]);
    let cjk = chunked(&["說明 https://example.test/p?代碼=", "值。結束\n"]);
    let line = "說明 https://example.test/p[query removed]。結束\n";
    assert_eq!(cjk, vec!["", line, ""]);
    let pending = chunked(&["說明 https://x.test/p?x=1。", "結束"]);
    assert_eq!(
        pending,
        vec!["", "", "說明 https://x.test/p[query removed]。結束"]
    );
    let twice = chunked(&["code: A1 ", "code: A1 ", "\n"]);
    assert_eq!(twice.concat(), "code: *** code: *** \n");
    assert!(twice.iter().all(|piece| !piece.contains("A1")));
    let lines = chunked(&["a https://x.test/?q=1\nb gsk_0123456789abcdef\nc"]);
    let first = "a https://x.test/[query removed]\nb ***\n";
    assert_eq!(lines, vec![first, "c"]);
}

#[test]
fn edge_held_value_split_and_unfinished_at_finish() {
    let (p, mut held) = (policy(), held_value_registry());
    register_held_value(&mut held, "Held-Secret-3");
    let split = pieces(&["x Held-Sec", "ret-3 y"], &p, &held);
    assert_eq!(split, vec!["", "", "x *** y"]);
    let plain = chunked(&["x Held-Sec", "ret-3 y"]).concat();
    assert_eq!(plain, "x Held-Secret-3 y");
    assert_eq!(pieces(&["end Held-Sec"], &p, &held).concat(), "end ***");
    assert_eq!(
        pieces(&["password=\"hun"], &p, &held).concat(),
        "password=***"
    );
}

#[test]
fn edge_screen_text_cases() {
    let (on, code) = (tty(true, true), code_only(CODE));
    assert_eq!(screen("", &code, &on), "ABCD-EFGH");
    assert_eq!(screen("   ", &code, &on), "   \nABCD-EFGH");
    assert_eq!(screen("請輸入代碼", &code, &on), "請輸入代碼\nABCD-EFGH");
    let twice = screen("ABCD-EFGH or ABCD-EFGH", &code, &tty(true, false));
    assert_eq!(twice, "*** or ***");
    assert_eq!(screen(SHOWN, &no_challenge(), &on), "enter the code shown");
    assert_eq!(screen("a  b", &code_only(""), &on), "a  b");
    assert_eq!(screen("a  b", &code_only("  "), &on), "a  b");
    assert_eq!(screen("go", &code_only("代碼-1"), &on), "go\n代碼-1");
    let both = SigninScreenChallenge {
        user_code: Some(CODE.to_string()),
        address: Some(validated(DEVICE, &[rule()])),
    };
    let visit = format!("visit {DEVICE}");
    let shown = format!("visit ***\nABCD-EFGH\n{DEVICE}");
    assert_eq!(screen(&visit, &both, &on), shown);
    assert_eq!(screen(&visit, &both, &tty(false, false)), "visit ***");
    assert_eq!(screen("go", &code, &tty(false, true)), "go\nABCD-EFGH");
}

#[test]
fn edge_record_text_cases() {
    let (p, held) = (policy(), held_value_registry());
    assert_eq!(record("", &p, &held), "");
    assert_eq!(record("   ", &p, &held), "   ");
    let zh = "請開啟 https://example.test/docs/api。預設關閉。";
    assert_eq!(record(zh, &p, &held), zh);
    let twice = "code: X1 code: X1";
    assert_eq!(record(twice, &p, &held), "code: *** code: ***");
    let sanitized = sanitize_signin_record("plain sign-in line", &p, &held);
    assert_eq!(sanitized.clone(), sanitized);
    assert_eq!(signin_record_text(&sanitized), "plain sign-in line");
}

#[test]
fn edge_log_path_value_non_ascii() {
    let root = std::env::temp_dir().join("登入 紀錄");
    let p = root.join(log_name());
    let trusted = trusted_signin_log_path(&p, &root).expect("CJK root");
    assert_eq!(trusted_signin_log_path_value(&trusted), p.as_path());
    assert_eq!(trusted.clone(), trusted);
}

#[test]
fn edge_address_text_is_the_validated_url() {
    let a = validated(DEVICE, &[rule()]);
    assert_eq!(signin_address_text(&a), DEVICE);
}

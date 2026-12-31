//! Unit and contract tests for `login_holder` and `codex_renew`.
//!
//! Every test uses a synthetic `<data_dir>/logins/<vendor>/` (`0700`/`0600`)
//! and fake stand-in programs. Never opens, copies, or touches real sign-ins.
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::codex_renew::{FreshOutcome, ensure_fresh_forced_from, fingerprint_now, renewal_due};
use crate::login_holder::{
    BAD_RIGHTS, LockCaller, LoginState, SeatMode, check_rights, ensure_private_dir,
    fingerprint_for, is_static_api_key_only, lock_for_turn, lock_holder, lock_path, push_to_seat,
    seed_for_turn, state_of, strip_refresh_bytes, try_lock_for_probe, unknown_refresh_names,
};
use crate::test_scratch::Scratch;

fn mk_private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn write_holder(data: &Path, runtime: &str, content: &[u8]) -> PathBuf {
    let dir = ensure_private_dir(data, runtime).unwrap();
    let path = wefton_execution_ports::person_login::wefton_login_primary_file(runtime, data)
        .expect("primary holder file");
    mk_private_dir(path.parent().unwrap());
    fs::write(&path, content).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(path.starts_with(&dir) || path.starts_with(data.join("logins")));
    path
}

fn codex_json(generation: u64) -> String {
    format!(
        "{{\"tokens\":{{\"id_token\":\"id-{generation}\",\"access_token\":\"at-{generation}\",\"refresh_token\":\"rt-{generation}\"}},\"last_refresh\":\"2026-12-28T00:00:00Z\"}}"
    )
}

fn muse_oauth_json(generation: u64) -> String {
    format!(
        "{{\"schema_version\":1,\"providers\":{{\"meta\":{{\"access_token\":\"at-{generation}\",\"refresh_token\":\"rt-{generation}\"}}}}}}"
    )
}

fn muse_api_key_json() -> String {
    "{\"schema_version\":1,\"providers\":{\"meta\":{\"api_key\":\"FAKE-KEY\"}}}\n".to_owned()
}

fn fake_codex_script(log_path: &Path, args_log: &Path, mode: &str) -> String {
    format!(
        r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> {args_log}
file="$CODEX_HOME/auth.json"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"codexHome":"x","platformFamily":"x","platformOs":"x","userAgent":"x"}}}}\n' "$id"
      ;;
    *'"method":"account/read"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf 'call\n' >> {log_path}
      case "{mode}" in
        renew)
          current=$(sed -n 's/.*"refresh_token":"\([^"]*\)".*/\1/p' "$file" | head -n 1)
          n=${{current#rt-}}; next="rt-$((n+1))"
          printf '{{"tokens":{{"id_token":"id","access_token":"a-%s","refresh_token":"%s"}}}}' "$next" "$next" > "$file.new" && mv "$file.new" "$file"
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"account":{{"id":"fake"}}}}}}\n' "$id"
          ;;
        unchanged)
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"account":{{"id":"fake"}}}}}}\n' "$id"
          ;;
        signed_out)
          printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"Not signed in. Run codex login"}}}}\n' "$id"
          ;;
      esac
      ;;
  esac
done
"#,
        log_path = log_path.display(),
        args_log = args_log.display(),
        mode = mode,
    )
}

#[test]
fn vendor_facts_cover_all_five_builtins_with_single_seat_mode() {
    use crate::login_holder::seat_mode;
    assert_eq!(seat_mode("openai.codex"), Some(SeatMode::StrippedCopy));
    assert_eq!(seat_mode("meta.muse"), Some(SeatMode::PrivateCopy));
    assert_eq!(seat_mode("xai.grok"), Some(SeatMode::PrivateCopy));
    assert_eq!(seat_mode("github.copilot"), Some(SeatMode::PrivateCopy));
    assert_eq!(seat_mode("google.agy"), Some(SeatMode::SharedReadOnly));
    assert_eq!(seat_mode("pi.pi"), None);
}

#[test]
fn wrong_rights_and_symlinks_are_refused_with_chmod_cure() {
    let data = Scratch::new("ownlogin-rights").unwrap();
    let auth = write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    assert!(check_rights(&data, "openai.codex").unwrap());

    // Wide file mode (0644) refused with chmod 600 cure.
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o644)).unwrap();
    let err = check_rights(&data, "openai.codex").unwrap_err();
    assert_eq!(err.reason, BAD_RIGHTS);
    assert!(err.cure.contains("chmod 600"), "{}", err.cure);
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();

    // Wide vendor directory mode (0755) refused with chmod 700 cure.
    let vendor_dir = auth.parent().unwrap();
    fs::set_permissions(vendor_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let err = check_rights(&data, "openai.codex").unwrap_err();
    assert_eq!(err.reason, BAD_RIGHTS);
    assert!(err.cure.contains("chmod 700"), "{}", err.cure);
    fs::set_permissions(vendor_dir, fs::Permissions::from_mode(0o700)).unwrap();

    // Wide logins root mode (0775, e.g. under umask 0002) refused.
    let logins = data.join("logins");
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o775)).unwrap();
    let err = check_rights(&data, "openai.codex").unwrap_err();
    assert_eq!(err.reason, BAD_RIGHTS);
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();

    // Symlink sign-in file refused.
    let decoy = data.join("decoy.json");
    fs::write(&decoy, b"{}").unwrap();
    fs::set_permissions(&decoy, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&auth).unwrap();
    std::os::unix::fs::symlink(&decoy, &auth).unwrap();
    let err = check_rights(&data, "openai.codex").unwrap_err();
    assert_eq!(err.reason, BAD_RIGHTS);
}

/// Seen with Codex 0.163.0: an interrupted sign-in leaves links to the
/// program itself below `tmp/arg0-linux`; the next sign-in must still start.
#[test]
fn links_a_tool_leaves_beside_its_sign_in_do_not_block_it() {
    use crate::login_holder::harden_login_permissions;
    let data = Scratch::new("ownlogin-tool-links").unwrap();
    let auth = write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let vendor = auth.parent().unwrap();
    let outside = data.join("outside");
    fs::write(&outside, b"x").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
    let kept = vendor.join("tmp/arg0-linux/codex-arg0abc");
    fs::create_dir_all(&kept).unwrap();
    std::os::unix::fs::symlink(&outside, kept.join("codex-linux-sandbox")).unwrap();
    std::os::unix::fs::symlink("/nowhere", kept.join("apply_patch")).unwrap();
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o644)).unwrap();

    harden_login_permissions(&data, "openai.codex").unwrap();
    assert!(check_rights(&data, "openai.codex").unwrap());
    // The link was not followed: what it points to keeps its rights.
    let mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644);

    // A link in the place of the sign-in file itself stays refused.
    fs::remove_file(&auth).unwrap();
    std::os::unix::fs::symlink(&outside, &auth).unwrap();
    let err = harden_login_permissions(&data, "openai.codex").unwrap_err();
    assert_eq!(err.path, auth);

    // So does a link in the place of a folder above a sign-in file.
    let muse = write_holder(&data, "meta.muse", b"{}");
    let folder = muse.parent().unwrap().to_path_buf();
    let moved = data.join("moved");
    fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &folder).unwrap();
    assert!(harden_login_permissions(&data, "meta.muse").is_err());
}

#[test]
fn two_data_dirs_and_person_home_are_completely_isolated() {
    let data_a = Scratch::new("ownlogin-a").unwrap();
    let data_b = Scratch::new("ownlogin-b").unwrap();
    let home = Scratch::new("ownlogin-home").unwrap();

    // Unreadable 0000 person decoy under $HOME.
    let person_codex = home.join(".codex");
    fs::create_dir_all(&person_codex).unwrap();
    let decoy = person_codex.join("auth.json");
    fs::write(&decoy, b"person-secret").unwrap();
    fs::set_permissions(&decoy, fs::Permissions::from_mode(0o000)).unwrap();

    write_holder(&data_a, "xai.grok", br#"{"refresh_token":"rt-A"}"#);
    write_holder(&data_b, "xai.grok", br#"{"refresh_token":"rt-B"}"#);

    let seat_a = Scratch::new("ownlogin-seat-a").unwrap();
    let seat_b = Scratch::new("ownlogin-seat-b").unwrap();
    let loan_a = seed_for_turn(&seat_a, Path::new(""), &data_a, "xai.grok", "agent-a")
        .unwrap()
        .unwrap();
    // Locking data_a never blocks data_b.
    let loan_b = seed_for_turn(&seat_b, Path::new(""), &data_b, "xai.grok", "agent-b")
        .unwrap()
        .unwrap();

    assert_eq!(
        fs::read_to_string(seat_a.join(".grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-A"}"#
    );
    assert_eq!(
        fs::read_to_string(seat_b.join(".grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-B"}"#
    );

    fs::write(
        seat_a.join(".grok/auth.json"),
        r#"{"refresh_token":"rt-A2"}"#,
    )
    .unwrap();
    fs::write(
        seat_b.join(".grok/auth.json"),
        r#"{"refresh_token":"rt-B2"}"#,
    )
    .unwrap();
    let _ = loan_a.collect();
    let _ = loan_b.collect();

    assert_eq!(
        fs::read_to_string(data_a.join("logins/xai.grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-A2"}"#
    );
    assert_eq!(
        fs::read_to_string(data_b.join("logins/xai.grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-B2"}"#
    );
    // Restore decoy perms so TempDir removes cleanly.
    fs::set_permissions(&decoy, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn codex_stripped_copy_and_push_never_leak_refresh_token() {
    let data = Scratch::new("ownlogin-codex-strip").unwrap();
    let seat = Scratch::new("ownlogin-codex-seat").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());

    let seeded = seed_for_turn(&seat, Path::new(""), &data, "openai.codex", "c1")
        .unwrap()
        .unwrap();
    let seat_auth = fs::read_to_string(seat.join("auth.json")).unwrap();
    assert!(
        !seat_auth.contains("rt-1"),
        "refresh token leaked: {seat_auth}"
    );
    assert!(
        seat_auth.contains("at-1"),
        "access token missing: {seat_auth}"
    );

    // Holder updates externally; push_to_seat delivers stripped copy.
    write_holder(&data, "openai.codex", codex_json(2).as_bytes());
    assert!(push_to_seat(&seat, Path::new(""), &data, "openai.codex").unwrap());
    let pushed = fs::read_to_string(seat.join("auth.json")).unwrap();
    assert!(
        !pushed.contains("rt-2"),
        "refresh token leaked on push: {pushed}"
    );
    assert!(
        pushed.contains("at-2"),
        "new access token missing: {pushed}"
    );

    // Seat writes garbage; collect never overwrites holder.
    fs::write(seat.join("auth.json"), b"{\"junk\":true}").unwrap();
    let _ = seeded.collect();
    assert!(
        fs::read_to_string(data.join("logins/openai.codex/auth.json"))
            .unwrap()
            .contains("rt-2")
    );
}

#[test]
fn codex_forced_renewal_uses_file_store_and_deduplicates_concurrent_seats() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "codex_forced_renewal_uses_file_store_and_deduplicates_concurrent_seats",
    ) {
        return;
    }
    let data = Scratch::new("ownlogin-codex-renew").unwrap();
    let bin = Scratch::new("ownlogin-codex-bin").unwrap();
    let calls = bin.join("calls");
    let args_log = bin.join("args");
    let fake = bin.join("codex");
    fs::write(&fake, fake_codex_script(&calls, &args_log, "renew")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());

    let before = fingerprint_now(&data).unwrap();
    // SAFETY: nextest isolates each test in its own process.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &fake);
        std::env::set_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS", "5");
    }

    // Two seats race on the same broken fingerprint: only ONE vendor call runs.
    let data_arc = Arc::new(data);
    let before_arc = Arc::new(before.clone());
    let ok_count = Arc::new(AtomicUsize::new(0));
    let t1 = std::thread::spawn({
        let d = Arc::clone(&data_arc);
        let b = Arc::clone(&before_arc);
        let c = Arc::clone(&ok_count);
        move || {
            if matches!(
                ensure_fresh_forced_from(&d, Some(&b)),
                FreshOutcome::Ready { renewed: true }
            ) {
                c.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let t2 = std::thread::spawn({
        let d = Arc::clone(&data_arc);
        let b = Arc::clone(&before_arc);
        let c = Arc::clone(&ok_count);
        move || {
            if matches!(
                ensure_fresh_forced_from(&d, Some(&b)),
                FreshOutcome::Ready { renewed: true }
            ) {
                c.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    t1.join().unwrap();
    t2.join().unwrap();

    #[allow(unsafe_code)]
    unsafe {
        std::env::remove_var("WEFTON_CODEX_BIN");
        std::env::remove_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS");
    }

    assert_eq!(ok_count.load(Ordering::SeqCst), 2);
    let call_lines = fs::read_to_string(&calls).unwrap();
    assert_eq!(
        call_lines.lines().count(),
        1,
        "expected exactly 1 vendor call, got:\n{call_lines}"
    );
    let args = fs::read_to_string(&args_log).unwrap();
    assert!(
        args.contains("cli_auth_credentials_store=file"),
        "codex must pass cli_auth_credentials_store=file: {args}"
    );
    assert_ne!(fingerprint_now(&data_arc).unwrap(), before);
}

#[test]
fn r8_b3_seeded_login_collect_is_idempotent_and_never_undoes_sign_out() {
    let data = Scratch::new("ownlogin-r8b3").unwrap();
    let seat = Scratch::new("ownlogin-r8b3-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);

    let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "worker-1")
        .unwrap()
        .unwrap();
    fs::write(seat.join(".grok/auth.json"), br#"{"refresh_token":"rt-2"}"#).unwrap();
    // Simulate sign-out while seat was running.
    fs::remove_file(&holder).unwrap();

    // First collect + second collect (via Drop) must NOT resurrect signed-out holder.
    let _ = loan.collect();
    let _ = loan.collect();
    drop(loan);
    assert!(!holder.exists(), "collect must never undo sign-out");
}

#[test]
fn r7_b1_unobserved_muse_oauth_spellings_and_static_api_key_detection() {
    assert!(is_static_api_key_only(muse_api_key_json().as_bytes()));
    assert!(!is_static_api_key_only(muse_oauth_json(1).as_bytes()));
    assert!(!is_static_api_key_only(
        br#"{"providers":{"meta":{"api_key":"k","oauth_token":"o"}}}"#
    ));
    let unknown = unknown_refresh_names(
        "meta.muse",
        br#"{"oauth_refresh_token_v2":"x","refresh_token":"ok"}"#,
    );
    assert!(
        unknown.contains(&"oauth_refresh_token_v2".to_owned()),
        "{unknown:?}"
    );
    assert!(!unknown.contains(&"refresh_token".to_owned()));

    // Strip refresh removes nested refresh_token for Codex.
    let stripped = strip_refresh_bytes("openai.codex", "auth.json", codex_json(7).as_bytes());
    let text = String::from_utf8(stripped).unwrap();
    assert!(!text.contains("rt-7"), "{text}");
    assert!(text.contains("at-7"), "{text}");
}

#[test]
fn state_machine_transitions_signed_in_renewing_sign_in_needed() {
    // A dropped lock stays held while a pre-exec child of any thread keeps
    // the descriptor, so this immediate re-take runs with no spawner beside.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "state_machine_transitions_signed_in_renewing_sign_in_needed",
    ) {
        return;
    }
    let data = Scratch::new("ownlogin-sm").unwrap();
    assert_eq!(
        state_of(&data, "openai.codex", None),
        LoginState::SignInNeeded
    );

    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let fp = fingerprint_for(&data, "openai.codex").unwrap();
    assert_eq!(state_of(&data, "openai.codex", None), LoginState::SignedIn);
    assert_eq!(
        state_of(&data, "openai.codex", Some(&fp)),
        LoginState::SignInNeeded
    );

    // Hold lock -> Renewing.
    let guard = lock_holder(
        &data,
        "openai.codex",
        true,
        Duration::ZERO,
        LockCaller::Turn,
    )
    .unwrap();
    assert_eq!(state_of(&data, "openai.codex", None), LoginState::Renewing);
    drop(guard);

    // New login moves fingerprint -> SignedIn again.
    write_holder(&data, "openai.codex", codex_json(2).as_bytes());
    assert_eq!(
        state_of(&data, "openai.codex", Some(&fp)),
        LoginState::SignedIn
    );
}

#[test]
fn r5_f1_probe_lock_stays_held_and_shared_lock_waits_for_probe() {
    // A dropped lock stays held while a pre-exec child of any thread keeps
    // the descriptor, so this immediate re-take runs with no spawner beside.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "r5_f1_probe_lock_stays_held_and_shared_lock_waits_for_probe",
    ) {
        return;
    }
    let data = Scratch::new("ownlogin-r5f1").unwrap();
    mk_private_dir(&data.join("logins"));
    mk_private_dir(&data.join("logins/google.agy"));

    let probe_lock = try_lock_for_probe(&data, "google.agy").unwrap().unwrap();
    let raw = fs::File::open(lock_path(&data, "google.agy")).unwrap();
    #[allow(unsafe_code)]
    let sh = unsafe { libc::flock(raw.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
    assert_ne!(sh, 0, "shared turn hold must stay out while probe holds EX");
    drop(probe_lock);

    let turn_lock = lock_for_turn(&data, "google.agy").unwrap().unwrap();
    assert!(try_lock_for_probe(&data, "google.agy").is_err());
    drop(turn_lock);
    assert!(try_lock_for_probe(&data, "google.agy").unwrap().is_some());
}

#[test]
fn clock_skew_plus_minus_24h_never_panics_or_corrupts() {
    let data = Scratch::new("ownlogin-clock").unwrap();
    let auth = write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let now = SystemTime::now();
    // +24h in future: file_age saturates safely to ZERO, renewal_due false.
    let future = now + Duration::from_secs(24 * 3600);
    fs::File::open(&auth).unwrap().set_modified(future).unwrap();
    assert!(!renewal_due(&data));

    // -24h in past: renewal_due true (beyond 20h threshold).
    let past = now - Duration::from_secs(24 * 3600);
    fs::File::open(&auth).unwrap().set_modified(past).unwrap();
    assert!(renewal_due(&data));
}

// ---- second review (crash part): made-up tokens only ----
fn rv_holder_text(data: &Path) -> String {
    fs::read_to_string(data.join("logins/xai.grok/auth.json")).unwrap()
}

#[test]
fn rv_new_shape_renewal_is_not_thrown_away() {
    let data = Scratch::new("rv-shape").unwrap();
    let seat = Scratch::new("rv-shape-seat").unwrap();
    write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1","legacy":1}"#);
    let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    let file = seat.join(".grok/auth.json");
    fs::write(&file, br#"{"refresh_token":"rt-2"}"#).unwrap();
    let _ = loan.collect();
    let kept = rv_holder_text(&data).contains("rt-2")
        || fs::read_to_string(&file).is_ok_and(|t| t.contains("rt-2"))
        || crate::login_holder::list_kept_beside(&data.join("logins/xai.grok/auth.json"))
            .iter()
            .any(|path| fs::read_to_string(path).is_ok_and(|t| t.contains("rt-2")));
    assert!(
        kept,
        "rt-2 exists nowhere; holder={}",
        rv_holder_text(&data),
    );
}

#[test]
fn rv_renewal_over_64k_is_not_thrown_away() {
    let data = Scratch::new("rv-big").unwrap();
    let seat = Scratch::new("rv-big-seat").unwrap();
    let pad = "x".repeat(70_000);
    write_holder(
        &data,
        "xai.grok",
        format!("{{\"refresh_token\":\"rt-1\",\"p\":\"{pad}\"}}").as_bytes(),
    );
    let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    let file = seat.join(".grok/auth.json");
    fs::write(
        &file,
        format!("{{\"refresh_token\":\"rt-2\",\"p\":\"{pad}\"}}"),
    )
    .unwrap();
    let _ = loan.collect();
    let kept = rv_holder_text(&data).contains("rt-2")
        || fs::read_to_string(&file).is_ok_and(|t| t.contains("rt-2"));
    assert!(kept, "rt-2 exists nowhere");
}

/// The head is what Copilot 1.0.104 really writes: two comment lines, then
/// the JSON. A renewed file of that form with its token is taken back;
/// the head alone or a cut file under it is dropped, never kept.
#[test]
fn a_renewed_copilot_file_with_its_comment_lines_is_taken_back() {
    use crate::login_holder::{TakeBack, holder_is_plain_json, list_kept_beside};
    let head =
        "// User settings belong in settings.json.\n// This file is managed automatically.\n";
    let body = |n: u8| {
        format!("{head}{{\n  \"url\": \"https://github.com\",\n  \"access_token\": \"t-{n}\"\n}}")
    };
    let data = Scratch::new("copilot-comments").unwrap();
    let seat = Scratch::new("copilot-comments-seat").unwrap();
    let holder = write_holder(&data, "github.copilot", body(1).as_bytes());
    assert_eq!(holder_is_plain_json(&data, "github.copilot"), Some(true));
    let lend = || {
        seed_for_turn(&seat, Path::new(""), &data, "github.copilot", "a")
            .unwrap()
            .unwrap()
    };
    let loan = lend();
    fs::write(seat.join(".copilot/config.json"), body(2)).unwrap();
    assert!(matches!(loan.collect().unwrap(), TakeBack::Taken));
    assert_eq!(fs::read_to_string(&holder).unwrap(), body(2));
    assert!(list_kept_beside(&holder).is_empty());

    // Comments alone, or a cut file under them, are still not a whole
    // file: dropped silently, the holder keeps the last good bytes.
    for bad in [head.to_owned(), format!("{head}{{\"access_token\": \"t-")] {
        let loan = lend();
        fs::write(seat.join(".copilot/config.json"), &bad).unwrap();
        assert!(
            matches!(loan.collect().unwrap(), TakeBack::Unchanged),
            "{bad:?} must be dropped, never taken"
        );
        assert_eq!(fs::read_to_string(&holder).unwrap(), body(2));
        assert!(list_kept_beside(&holder).is_empty());
    }
}

// Grok writes strict JSON, never `//` lines. A Grok renewal with a comment
// line is foreign: dropped silently, never written to the holder.
#[test]
fn grok_comment_renewal_is_dropped() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    let data = Scratch::new("grok-comment").unwrap();
    let seat = Scratch::new("grok-comment-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(
        seat.join(".grok/auth.json"),
        "//evil\n{\"refresh_token\":\"rt-2\"}",
    )
    .unwrap();
    let back = loan.collect().unwrap();
    assert!(
        matches!(back, TakeBack::Unchanged),
        "comment-led Grok renewal must be dropped, not taken: {back:?}"
    );
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        "{\"refresh_token\":\"rt-1\"}"
    );
    assert!(list_kept_beside(&holder).is_empty());
}

#[test]
fn f1_half_written_and_empty_renewal_dropped_holder_keeps_last_good() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    for (label, content) in [
        ("empty", &b""[..]),
        ("half", &b"{\"refresh_token\":\"rt-2"[..]),
    ] {
        let data = Scratch::new(&format!("f1-{label}")).unwrap();
        let seat = Scratch::new(&format!("f1-{label}-seat")).unwrap();
        let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
        let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
            .unwrap()
            .unwrap();
        fs::write(seat.join(".grok/auth.json"), content).unwrap();
        let res = loan.collect().unwrap();
        assert!(
            matches!(res, TakeBack::Unchanged),
            "{label}: expected Unchanged (dropped), got {res:?}"
        );
        assert!(
            list_kept_beside(&holder).is_empty(),
            "{label}: nothing is kept beside"
        );
        assert!(rv_holder_text(&data).contains("rt-1"));
        assert!(
            !data
                .join("logins/xai.grok/auth.json.wefton-pending")
                .exists()
        );
    }
}

#[test]
fn f1_renewal_over_1m_is_dropped_holder_untouched() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    let data = Scratch::new("f1-over1m").unwrap();
    let seat = Scratch::new("f1-over1m-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    let pad = "z".repeat(1024 * 1024 + 4096);
    let big = format!("{{\"refresh_token\":\"rt-2\",\"pad\":\"{pad}\"}}");
    fs::write(seat.join(".grok/auth.json"), big.as_bytes()).unwrap();
    match loan.collect().unwrap() {
        TakeBack::Unchanged => {}
        other => panic!("expected Unchanged (dropped), got {other:?}"),
    }
    assert!(rv_holder_text(&data).contains("rt-1"));
    assert!(list_kept_beside(&holder).is_empty());
}

#[test]
fn f1_three_sequential_renewals_last_wins_no_kept_files() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    let data = Scratch::new("f1-seq").unwrap();
    let seat = Scratch::new("f1-seq-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1","k":1}"#);
    for n in 1..=3u64 {
        let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
            .unwrap()
            .unwrap();
        fs::write(
            seat.join(".grok/auth.json"),
            format!("{{\"refresh_token\":\"rt-new-{n}\"}}"),
        )
        .unwrap();
        assert!(
            matches!(loan.collect().unwrap(), TakeBack::Taken),
            "round {n}: a whole renewal at the current generation is taken"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-new-3"),
        "the last renewal stands"
    );
    assert!(
        list_kept_beside(&holder).is_empty(),
        "no kept-beside files remain"
    );
}

#[test]
fn f2_codex_probe_never_waits_for_renewal_lock() {
    let data = Scratch::new("f2-codex-probe").unwrap();
    let auth = write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let past = SystemTime::now() - Duration::from_secs(24 * 3600);
    fs::File::open(&auth).unwrap().set_modified(past).unwrap();
    let _held = lock_holder(
        &data,
        "openai.codex",
        true,
        Duration::ZERO,
        LockCaller::Turn,
    )
    .unwrap();
    let start = Instant::now();
    let _ = crate::codex_renew::ensure_fresh_for_probe(&data);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "probe waited {:?} behind held lock",
        start.elapsed()
    );
}

#[test]
fn rv_killed_holder_does_not_leave_a_renewal_running_unlocked() {
    if let Some(data) = std::env::var_os("RV_CHILD") {
        let _ = ensure_fresh_forced_from(Path::new(&data), None);
        return;
    }
    let data = Scratch::new("rv-orphan").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let bin = data.join("fake-codex");
    // answers `initialize`, then is "at the vendor" for 2 s without looking at stdin,
    // and writes rt-2 before exiting
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nread -r l\necho '{{\"id\":1,\"result\":{{}}}}'\necho $$ > {}\nsleep 2\nprintf '%s' '{}' > \"$CODEX_HOME/auth.json\"\nchmod 600 \"$CODEX_HOME/auth.json\"\n",
            data.join("pid").display(),
            codex_json(2)
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bwrap_launch::loginrenew_tests::rv_killed_holder_does_not_leave_a_renewal_running_unlocked",
        ])
        .env("RV_CHILD", &*data)
        .env("WEFTON_CODEX_BIN", &bin)
        .spawn()
        .unwrap();
    let start = Instant::now();
    let pid = loop {
        if let Ok(text) = fs::read_to_string(data.join("pid"))
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "stand-in never started"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    child.kill().unwrap();
    child.wait().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let alive = fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "));
    let free = lock_holder(
        &data,
        "openai.codex",
        true,
        Duration::ZERO,
        LockCaller::Turn,
    )
    .is_ok();
    assert!(
        !(alive && free),
        "the renewing program {pid} lives on while the lock is free"
    );
    // Let the renewing child finish: it writes rt-2 and releases the lock on exit.
    let _released = lock_holder(
        &data,
        "openai.codex",
        true,
        Duration::from_secs(10),
        LockCaller::Turn,
    )
    .expect("lock must free after renewing child exits");
    let saved = fs::read_to_string(data.join("logins/openai.codex/auth.json")).unwrap();
    assert!(
        saved.contains("rt-2"),
        "renewing child must finish writing rt-2: {saved}"
    );
}

#[test]
fn f4_slow_renewal_finishes_within_hard_limit_and_post_kill_checks_result() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "f4_slow_renewal_finishes_within_hard_limit_and_post_kill_checks_result",
    ) {
        return;
    }
    // 1. Exceeds soft RPC timeout (1s) but replies before hard limit (5s).
    let data = Scratch::new("f4-slow").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let bin = data.join("fake-codex");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"initialize\"'*) echo '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}' ;;\n    *'\"account/read\"'*) sleep 2; printf '%s' '{}' > \"$CODEX_HOME/auth.json\"; chmod 600 \"$CODEX_HOME/auth.json\"; echo '{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"account\":{{\"id\":\"ok\"}}}}}}' ;;\n  esac\ndone\n",
            codex_json(2)
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: nextest runs each test in its own process.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin);
        std::env::set_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS", "1");
        std::env::set_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS", "5");
    }
    let fp = fingerprint_now(&data);
    let out = ensure_fresh_forced_from(&data, fp.as_deref());
    assert_eq!(out, FreshOutcome::Ready { renewed: true });

    // 2. Writes auth.json without replying and hangs past hard limit (2s):
    //    killed at hard limit, post-exit check still detects rt-2.
    let data2 = Scratch::new("f4-hard").unwrap();
    write_holder(&data2, "openai.codex", codex_json(1).as_bytes());
    let bin2 = data2.join("fake-codex-hang");
    fs::write(
        &bin2,
        format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"initialize\"'*) echo '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}' ;;\n    *'\"account/read\"'*) printf '%s' '{}' > \"$CODEX_HOME/auth.json\"; chmod 600 \"$CODEX_HOME/auth.json\"; sleep 30 ;;\n  esac\ndone\n",
            codex_json(2)
        ),
    )
    .unwrap();
    fs::set_permissions(&bin2, fs::Permissions::from_mode(0o755)).unwrap();
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin2);
        std::env::set_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS", "1");
        std::env::set_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS", "2");
    }
    let fp2 = fingerprint_now(&data2);
    let out2 = ensure_fresh_forced_from(&data2, fp2.as_deref());
    #[allow(unsafe_code)]
    unsafe {
        std::env::remove_var("WEFTON_CODEX_BIN");
        std::env::remove_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS");
        std::env::remove_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS");
    }
    assert_eq!(out2, FreshOutcome::Ready { renewed: true });
}

#[test]
fn rv_forced_renewal_without_network_does_not_ask_for_sign_in() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "rv_forced_renewal_without_network_does_not_ask_for_sign_in",
    ) {
        return;
    }
    let data = Scratch::new("rv-net").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let bin = data.join("fake-codex");
    fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: nextest runs this test alone in its process.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin)
    };
    let fp = fingerprint_now(&data);
    let out = ensure_fresh_forced_from(&data, fp.as_deref());
    assert_ne!(
        out,
        FreshOutcome::SignInRequired,
        "program failed to answer, the sign-in was never refused"
    );
    assert_eq!(out, FreshOutcome::CouldNotAsk);
}

#[test]
fn f5_missing_codex_busy_and_signed_out_outcomes() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "f5_missing_codex_busy_and_signed_out_outcomes",
    ) {
        return;
    }
    // 1. Missing codex binary -> CouldNotAsk.
    let data = Scratch::new("f5-missing").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let empty_dir = Scratch::new("f5-empty-path").unwrap();
    #[allow(unsafe_code)]
    unsafe {
        std::env::remove_var("WEFTON_CODEX_BIN");
        std::env::set_var("PATH", &*empty_dir);
    }
    let fp = fingerprint_now(&data);
    assert_eq!(
        ensure_fresh_forced_from(&data, fp.as_deref()),
        FreshOutcome::CouldNotAsk
    );

    // 2. Explicit signed-out JSON-RPC answer -> SignInRequired.
    let data2 = Scratch::new("f5-signed-out").unwrap();
    write_holder(&data2, "openai.codex", codex_json(1).as_bytes());
    let bin = data2.join("fake-codex");
    let calls = data2.join("calls");
    let args = data2.join("args");
    fs::write(&bin, fake_codex_script(&calls, &args, "signed_out")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin);
    }
    let fp2 = fingerprint_now(&data2);
    assert_eq!(
        ensure_fresh_forced_from(&data2, fp2.as_deref()),
        FreshOutcome::SignInRequired
    );

    // 3. Timeout without answer -> CouldNotAsk.
    let data3 = Scratch::new("f5-timeout").unwrap();
    write_holder(&data3, "openai.codex", codex_json(1).as_bytes());
    let bin3 = data3.join("fake-codex-slow");
    fs::write(&bin3, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&bin3, fs::Permissions::from_mode(0o755)).unwrap();
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin3);
        std::env::set_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS", "1");
        std::env::set_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS", "2");
    }
    let fp3 = fingerprint_now(&data3);
    assert_eq!(
        ensure_fresh_forced_from(&data3, fp3.as_deref()),
        FreshOutcome::CouldNotAsk
    );
    #[allow(unsafe_code)]
    unsafe {
        std::env::remove_var("WEFTON_CODEX_BIN");
        std::env::remove_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS");
        std::env::remove_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS");
    }
}

#[test]
fn step6_kill_table_record_without_seat_keeps_old_token() {
    let data = Scratch::new("s6-no-seat").unwrap();
    let seat = Scratch::new("s6-no-seat-dir").unwrap();
    write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let loan = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::remove_file(seat.join(".grok/auth.json")).unwrap();
    drop(loan);
    assert!(rv_holder_text(&data).contains("rt-1"));
    assert!(
        !data
            .join("logins/xai.grok/auth.json.wefton-pending")
            .exists()
    );
}

#[test]
fn step6_fifo_lock_queue_serves_in_order_and_reaps_dead_ticket() {
    let data = Scratch::new("s6-fifo").unwrap();
    let queue = data.join("locks/login-xai.grok.queue");
    mk_private_dir(&queue);
    // Plant a dead (unflocked) stale ticket at the front of the queue.
    let dead = queue.join("00000000000000000001-0000000000-ex-deadbeef.ticket");
    fs::write(&dead, b"").unwrap();
    fs::set_permissions(&dead, fs::Permissions::from_mode(0o600)).unwrap();

    let held = lock_holder(
        &data,
        "xai.grok",
        true,
        Duration::from_secs(2),
        LockCaller::Turn,
    )
    .unwrap();
    assert!(!dead.exists(), "dead ticket must be reaped automatically");

    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut handles = Vec::new();
    for idx in 1..=5usize {
        let d = data.to_path_buf();
        let o = Arc::clone(&order);
        handles.push(std::thread::spawn(move || {
            let _g = lock_holder(
                &d,
                "xai.grok",
                true,
                Duration::from_secs(10),
                LockCaller::Turn,
            )
            .unwrap();
            o.lock().unwrap().push(idx);
            std::thread::sleep(Duration::from_millis(15));
        }));
        // Ensure distinct arrival ordering across threads.
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(held);
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(
        *order.lock().unwrap(),
        vec![1, 2, 3, 4, 5],
        "simultaneous in-process waiters must be served in ticket order"
    );
}

#[test]
fn r4_step1_probe_dir_deleted_on_taken_unchanged_and_dropped() {
    use crate::login_holder::list_kept_beside;
    // Case A: foreign shape -> dropped: probe dir is deleted, the holder
    // keeps its bytes, nothing is kept beside.
    let data_a = Scratch::new("r4-s1-keep-a").unwrap();
    let holder_a = write_holder(&data_a, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let probe_a = crate::usage_probe::prepare("xai.grok", &data_a).unwrap();
    let dir_a = fs::read_dir(data_a.join("tmp"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    fs::write(dir_a.join(".grok/auth.json"), br#"{"other_key":"v"}"#).unwrap();
    drop(probe_a);
    assert!(
        !dir_a.exists(),
        "probe dir is deleted when its renewal is dropped"
    );
    assert!(list_kept_beside(&holder_a).is_empty());
    assert_eq!(
        fs::read_to_string(&holder_a).unwrap(),
        "{\"refresh_token\":\"rt-1\"}"
    );

    // Case B: Valid renewal -> Taken: probe dir IS deleted.
    let data_b = Scratch::new("r4-s1-keep-b").unwrap();
    write_holder(&data_b, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let probe_b = crate::usage_probe::prepare("xai.grok", &data_b).unwrap();
    let dir_b = fs::read_dir(data_b.join("tmp"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    fs::write(
        dir_b.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    drop(probe_b);
    assert!(!dir_b.exists(), "probe dir should be deleted on Taken");
    assert!(rv_holder_text(&data_b).contains("rt-2"));

    // Case C: Unchanged -> Unchanged: probe dir IS deleted.
    let data_c = Scratch::new("r4-s1-keep-c").unwrap();
    write_holder(&data_c, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let probe_c = crate::usage_probe::prepare("xai.grok", &data_c).unwrap();
    let dir_c = fs::read_dir(data_c.join("tmp"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    drop(probe_c);
    assert!(!dir_c.exists(), "probe dir should be deleted on Unchanged");
}

#[test]
fn r4_step5_failed_rpc_and_too_much_output_wait_until_hard_limit_and_check_store() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "r4_step5_failed_rpc_and_too_much_output_wait_until_hard_limit_and_check_store",
    ) {
        return;
    }
    // Subcase A: 64 unrelated notifications -> SendResult::Failed, child waits
    // for stdin EOF, sleeps 6s (> 5s GRACE_EXIT), then writes rt-2 and exits.
    let data_a = Scratch::new("r4-s5-flood").unwrap();
    write_holder(&data_a, "openai.codex", codex_json(1).as_bytes());
    let bin_a = data_a.join("fake-codex-flood");
    fs::write(
        &bin_a,
        format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"initialize\"'*) echo '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}' ;;\n    *'\"account/read\"'*)\n      i=0\n      while [ \"$i\" -lt 64 ]; do\n        echo '{{\"jsonrpc\":\"2.0\",\"method\":\"note\",\"params\":{{}}}}'\n        i=$((i + 1))\n      done\n      cat >/dev/null\n      sleep 6\n      printf '%s' '{}' > \"$CODEX_HOME/auth.json\"\n      chmod 600 \"$CODEX_HOME/auth.json\"\n      exit 0\n      ;;\n  esac\ndone\n",
            codex_json(2)
        ),
    )
    .unwrap();
    fs::set_permissions(&bin_a, fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: nextest runs each test in its own process.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin_a);
        std::env::set_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS", "2");
        std::env::set_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS", "12");
    }
    let fp_a = fingerprint_now(&data_a);
    let out_a = ensure_fresh_forced_from(&data_a, fp_a.as_deref());
    assert_eq!(
        out_a,
        FreshOutcome::Ready { renewed: true },
        "flooded RPC must wait until hard limit and detect rt-2"
    );
    assert!(
        fs::read_to_string(data_a.join("logins/openai.codex/auth.json"))
            .unwrap()
            .contains("rt-2")
    );

    // Subcase B: stdout closed after account/read -> SendResult::Failed, child
    // waits for stdin EOF, sleeps 6s (> 5s GRACE_EXIT), then writes rt-2 and exits.
    let data_b = Scratch::new("r4-s5-close").unwrap();
    write_holder(&data_b, "openai.codex", codex_json(1).as_bytes());
    let bin_b = data_b.join("fake-codex-close");
    fs::write(
        &bin_b,
        format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"initialize\"'*) echo '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}' ;;\n    *'\"account/read\"'*)\n      exec >&-\n      cat >/dev/null\n      sleep 6\n      printf '%s' '{}' > \"$CODEX_HOME/auth.json\"\n      chmod 600 \"$CODEX_HOME/auth.json\"\n      exit 0\n      ;;\n  esac\ndone\n",
            codex_json(2)
        ),
    )
    .unwrap();
    fs::set_permissions(&bin_b, fs::Permissions::from_mode(0o755)).unwrap();
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin_b);
        std::env::set_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS", "2");
        std::env::set_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS", "12");
    }
    let fp_b = fingerprint_now(&data_b);
    let out_b = ensure_fresh_forced_from(&data_b, fp_b.as_deref());
    #[allow(unsafe_code)]
    unsafe {
        std::env::remove_var("WEFTON_CODEX_BIN");
        std::env::remove_var("WEFTON_CODEX_RENEW_TIMEOUT_SECS");
        std::env::remove_var("WEFTON_CODEX_RENEW_HARD_TIMEOUT_SECS");
    }
    assert_eq!(
        out_b,
        FreshOutcome::Ready { renewed: true },
        "disconnected stdout RPC must wait until hard limit and detect rt-2"
    );
    assert!(
        fs::read_to_string(data_b.join("logins/openai.codex/auth.json"))
            .unwrap()
            .contains("rt-2")
    );
}

#[test]
fn r4_step6_valid_unchanged_account_read_is_ready_not_signed_out() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "r4_step6_valid_unchanged_account_read_is_ready_not_signed_out",
    ) {
        return;
    }
    let data = Scratch::new("r4-s6-valid").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let bin = data.join("fake-codex-valid");
    fs::write(
        &bin,
        "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"initialize\"'*) echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}' ;;\n    *'\"account/read\"'*) echo '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"account\":{\"id\":\"acct-ok\"}}}' ;;\n  esac\ndone\n",
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: nextest runs each test in its own process.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &bin);
    }
    let fp = fingerprint_now(&data);
    let out = ensure_fresh_forced_from(&data, fp.as_deref());
    #[allow(unsafe_code)]
    unsafe {
        std::env::remove_var("WEFTON_CODEX_BIN");
    }
    assert_eq!(
        out,
        FreshOutcome::Ready { renewed: false },
        "valid unchanged account/read must NOT be treated as signed out"
    );
}

/// TWOMUSE: Codex and Antigravity run two at once (unchanged).
#[test]
fn twomuse_codex_and_agy_run_two_at_once() {
    let data = Scratch::new("twomuse-codex-two").unwrap();
    let seat1 = Scratch::new("twomuse-codex-s1").unwrap();
    let seat2 = Scratch::new("twomuse-codex-s2").unwrap();
    write_holder(&data, "openai.codex", codex_json(1).as_bytes());
    let first = seed_for_turn(&seat1, Path::new(""), &data, "openai.codex", "c1")
        .unwrap()
        .unwrap();
    let second = seed_for_turn(&seat2, Path::new(""), &data, "openai.codex", "c2")
        .unwrap()
        .unwrap();
    for seat in [&seat1, &seat2] {
        assert!(
            !fs::read_to_string(seat.join("auth.json"))
                .unwrap()
                .contains("rt-1"),
            "no refresh token in a Codex seat copy"
        );
    }
    drop(first);
    drop(second);
    let data = Scratch::new("twomuse-agy-two").unwrap();
    write_holder(&data, "google.agy", br#"{"token":"t"}"#);
    let first = lock_for_turn(&data, "google.agy").unwrap().unwrap();
    let second = lock_for_turn(&data, "google.agy").unwrap().unwrap();
    drop(first);
    drop(second);
}

/// TWOMUSE private copies: two, then five seats of one vendor seed
/// side by side at once, for Muse, Grok and Copilot alike. No loan,
/// no wait, no shared folder.
#[test]
fn twomuse_private_two_and_five_seed_side_by_side() {
    for (runtime, seat_rel, holder_rel) in [
        (
            "meta.muse",
            ".config/muse/auth.json",
            "logins/meta.muse/muse/auth.json",
        ),
        ("xai.grok", ".grok/auth.json", "logins/xai.grok/auth.json"),
        (
            "github.copilot",
            ".copilot/config.json",
            "logins/github.copilot/config.json",
        ),
    ] {
        let data = Scratch::new(&format!("twomuse-side-{runtime}")).unwrap();
        let start = br#"{"refresh_token":"rt-1","access_token":"a-1"}"#;
        write_holder(&data, runtime, start);
        for count in [2, 5] {
            let mut seats = Vec::new();
            let mut guards = Vec::new();
            for n in 0..count {
                let seat = Scratch::new(&format!("twomuse-side-{runtime}-{count}-{n}")).unwrap();
                let guard = seed_for_turn(&seat, Path::new(""), &data, runtime, &format!("w{n}"))
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    fs::read(seat.join(seat_rel)).unwrap(),
                    start,
                    "{runtime}: seat {n} of {count} holds the holder's bytes"
                );
                seats.push(seat);
                guards.push(guard);
            }
            for guard in guards {
                let _ = guard.collect();
            }
            assert_eq!(
                fs::read(data.join(holder_rel)).unwrap(),
                start,
                "{runtime}: quiet seats change nothing"
            );
        }
    }
}

/// TWOMUSE private copies: one seat's renewal reaches the holder at
/// once (here: Grok A renews, C seeds after and gets it). A running
/// seat's file is NEVER changed: B keeps its old bytes past two ticks,
/// and its own bytes are thrown away at collect, never written back.
#[test]
fn twomuse_private_renewal_reaches_other_seats() {
    use crate::login_holder::TakeBack;
    let data = Scratch::new("twomuse-gossip").unwrap();
    let seat_a = Scratch::new("twomuse-gossip-a").unwrap();
    let seat_b = Scratch::new("twomuse-gossip-b").unwrap();
    let seat_c = Scratch::new("twomuse-gossip-c").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let first = seed_for_turn(&seat_a, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    let second = seed_for_turn(&seat_b, Path::new(""), &data, "xai.grok", "b")
        .unwrap()
        .unwrap();
    fs::write(
        seat_a.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    assert!(
        matches!(first.collect().unwrap(), TakeBack::Taken),
        "A's renewal is taken"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the renewal reached the holder"
    );
    // A seat seeded after sees the renewal in its copy.
    let third = seed_for_turn(&seat_c, Path::new(""), &data, "xai.grok", "c")
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(seat_c.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-2"),
        "a later seat is seeded from the renewed holder"
    );
    let _ = third.collect();
    // The running seat is never touched: past two ticks it still holds
    // exactly what it was given.
    std::thread::sleep(Duration::from_millis(4500));
    assert_eq!(
        fs::read_to_string(seat_b.join(".grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-1"}"#,
        "no running seat's file is ever changed"
    );
    assert!(
        matches!(second.collect().unwrap(), TakeBack::Unchanged),
        "the stale seat's bytes are thrown away"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the stale seat changed nothing back"
    );
}

/// TWOMUSE private copies: two renewals at the same moment. The first
/// wins by the hash rule; the loser is thrown away silently and keeps
/// its own bytes (no running seat's file is ever changed). No time is
/// compared, nothing is kept, no second file stands beside the holder.
#[test]
fn twomuse_private_simultaneous_renewals_first_wins_loser_keeps_own() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    let data = Scratch::new("twomuse-race").unwrap();
    let seat_a = Scratch::new("twomuse-race-a").unwrap();
    let seat_b = Scratch::new("twomuse-race-b").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-0"}"#);
    let first = seed_for_turn(&seat_a, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    let second = seed_for_turn(&seat_b, Path::new(""), &data, "xai.grok", "b")
        .unwrap()
        .unwrap();
    fs::write(seat_a.join(".grok/auth.json"), br#"{"refresh_token":"T1"}"#).unwrap();
    fs::write(seat_b.join(".grok/auth.json"), br#"{"refresh_token":"T2"}"#).unwrap();
    assert!(matches!(first.collect().unwrap(), TakeBack::Taken));
    assert_eq!(
        fs::read_to_string(seat_b.join(".grok/auth.json")).unwrap(),
        r#"{"refresh_token":"T2"}"#,
        "the loser keeps its own bytes while running"
    );
    assert!(
        matches!(second.collect().unwrap(), TakeBack::Unchanged),
        "the loser is discarded, never kept"
    );
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        r#"{"refresh_token":"T1"}"#
    );
    assert!(list_kept_beside(&holder).is_empty());
    assert!(
        !data
            .join("logins/xai.grok/auth.json.wefton-generation")
            .exists(),
        "no second file stands beside the holder"
    );
    // With stated times the first still wins: no time is compared, so a
    // later `exp` arriving second loses to the earlier arrival. Muse in
    // its real shape (flat bytes are not the vendor's full shape).
    let data = Scratch::new("twomuse-race-newer").unwrap();
    let seat_a = Scratch::new("twomuse-race-newer-a").unwrap();
    let seat_b = Scratch::new("twomuse-race-newer-b").unwrap();
    let shape = |n: u64, exp: u64| {
        format!(
            "{{\"schema_version\":1,\"providers\":{{\"meta\":{{\"access_token\":\"a-{n}\",\"refresh_token\":\"rt-{n}\",\"exp\":{exp}}}}}}}"
        )
    };
    let holder = write_holder(&data, "meta.muse", shape(1, 1000).as_bytes());
    let first = seed_for_turn(&seat_a, Path::new(""), &data, "meta.muse", "a")
        .unwrap()
        .unwrap();
    let second = seed_for_turn(&seat_b, Path::new(""), &data, "meta.muse", "b")
        .unwrap()
        .unwrap();
    fs::write(seat_a.join(".config/muse/auth.json"), shape(2, 2000)).unwrap();
    fs::write(seat_b.join(".config/muse/auth.json"), shape(3, 3000)).unwrap();
    assert!(matches!(first.collect().unwrap(), TakeBack::Taken));
    assert_eq!(
        fs::read_to_string(seat_b.join(".config/muse/auth.json")).unwrap(),
        shape(3, 3000),
        "the later-exp seat keeps its own bytes"
    );
    assert!(
        matches!(second.collect().unwrap(), TakeBack::Unchanged),
        "the later expiry loses: nothing compares times"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the first arrival stands"
    );
    assert!(list_kept_beside(&holder).is_empty());
}

/// TWOMUSE private copies: a crashed turn's renewal is taken when
/// ANOTHER seat starts next (no crash blocks anyone); a stale leftover
/// with no record never clobbers the holder, whatever its mtime says.
#[test]
fn twomuse_private_crash_orphan_taken_stale_leftover_dropped() {
    // The crash: renewed, then abandoned without any collect, exactly as
    // a SIGKILLed turn leaves its seat file and host-side record.
    let data = Scratch::new("twomuse-orphan").unwrap();
    let seat = Scratch::new("twomuse-orphan-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let crashed = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(seat.join(".grok/auth.json"), br#"{"refresh_token":"rt-2"}"#).unwrap();
    // The host-side record and its lock are private whatever the umask.
    let seats_dir = data.join("logins/xai.grok/.wefton-seats");
    assert_eq!(
        fs::metadata(&seats_dir).unwrap().permissions().mode() & 0o777,
        0o700,
        "the seats folder is 0700"
    );
    let mut records = 0;
    for entry in fs::read_dir(&seats_dir).unwrap().flatten() {
        records += 1;
        assert_eq!(
            fs::metadata(entry.path()).unwrap().permissions().mode() & 0o777,
            0o600,
            "every seat record file is 0600"
        );
    }
    assert_eq!(records, 2, "one record and its lock");
    crashed.abandon_without_collect();
    std::mem::forget(crashed);
    // ANOTHER seat starting next recovers the renewal: the holder
    // carries it and the fresh copy matches it.
    let other = Scratch::new("twomuse-orphan-other").unwrap();
    let next = seed_for_turn(&other, Path::new(""), &data, "xai.grok", "b")
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the crash orphan reached the holder"
    );
    assert!(
        fs::read_to_string(other.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-2"),
        "the fresh copy carries the recovered renewal"
    );
    assert!(
        !seat.join(".grok/auth.json").exists(),
        "the dead seat's file is cleaned with its record"
    );
    assert!(
        !data
            .join("logins/xai.grok/auth.json.wefton-generation")
            .exists(),
        "no second file stands beside the holder"
    );
    let _ = next.collect();
    // The stale leftover: a seat file with no record at all (its removal
    // once failed), even with a newer mtime, is not a renewal: only
    // records drive recovery, and the next seed overwrites the leftover.
    let data = Scratch::new("twomuse-stale").unwrap();
    let seat = Scratch::new("twomuse-stale-seat").unwrap();
    let dir = seat.join(".grok");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("auth.json"), br#"{"refresh_token":"rt-0"}"#).unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let newer = fs::metadata(&holder)
        .unwrap()
        .modified()
        .unwrap()
        .checked_add(Duration::from_secs(60))
        .unwrap();
    fs::File::options()
        .write(true)
        .open(dir.join("auth.json"))
        .unwrap()
        .set_modified(newer)
        .unwrap();
    let next = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-1"),
        "the stale leftover never clobbered the newer holder"
    );
    assert!(
        fs::read_to_string(seat.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-1"),
        "the fresh copy carries the holder"
    );
    let _ = next.collect();
}

/// TWOMUSE private copies: a hostile seat file (symlink, folder,
/// 2 MiB blob, other JSON shape) never reaches the holder.
#[test]
fn twomuse_private_hostile_seat_file_never_reaches_holder() {
    let data = Scratch::new("twomuse-hostile").unwrap();
    let holder = write_holder(&data, "meta.muse", br#"{"refresh_token":"rt-1"}"#);
    for (label, plant) in [
        ("link", "link"),
        ("dir", "dir"),
        ("big", "big"),
        ("shape", "shape"),
    ] {
        let seat = Scratch::new(&format!("twomuse-hostile-{label}")).unwrap();
        let guard = seed_for_turn(&seat, Path::new(""), &data, "meta.muse", "a")
            .unwrap()
            .unwrap();
        let file = seat.join(".config/muse/auth.json");
        fs::remove_file(&file).unwrap();
        match plant {
            "link" => std::os::unix::fs::symlink("/etc/hostname", &file).unwrap(),
            "dir" => fs::create_dir(&file).unwrap(),
            "big" => fs::write(&file, vec![b'x'; 2 * 1024 * 1024]).unwrap(),
            _ => fs::write(&file, b"[1,2]").unwrap(),
        }
        let _ = guard.collect();
        assert_eq!(
            fs::read_to_string(&holder).unwrap(),
            r#"{"refresh_token":"rt-1"}"#,
            "{label}: the holder is untouched"
        );
    }
}

/// TWOMUSE private copies: logout in mid-turn wins. Even a whole,
/// valid renewal is dropped (never resurrected, never kept), and a fresh
/// sign-in stands unchallenged.
#[test]
fn twomuse_private_logout_mid_turn_wins() {
    use crate::login_holder::list_kept_beside;
    let data = Scratch::new("twomuse-logout").unwrap();
    let seat_a = Scratch::new("twomuse-logout-a").unwrap();
    let seat_b = Scratch::new("twomuse-logout-b").unwrap();
    let holder = write_holder(&data, "github.copilot", br#"{"refresh_token":"rt-1"}"#);
    let running = seed_for_turn(&seat_a, Path::new(""), &data, "github.copilot", "a")
        .unwrap()
        .unwrap();
    fs::write(
        seat_a.join(".copilot/config.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    fs::remove_file(&holder).unwrap();
    let _ = running.collect();
    assert!(!holder.exists(), "logout wins: nothing is resurrected");
    assert!(
        list_kept_beside(&holder).is_empty(),
        "the dropped renewal leaves no secret behind"
    );
    fs::write(&holder, br#"{"refresh_token":"rt-9"}"#).unwrap();
    fs::set_permissions(&holder, fs::Permissions::from_mode(0o600)).unwrap();
    let next = seed_for_turn(&seat_b, Path::new(""), &data, "github.copilot", "b")
        .unwrap()
        .unwrap();
    assert_eq!(
        fs::read_to_string(seat_b.join(".copilot/config.json")).unwrap(),
        r#"{"refresh_token":"rt-9"}"#,
        "the fresh sign-in stands unchallenged"
    );
    let _ = next.collect();
}

/// A renews (taken). B, still on the old bytes, renews
/// from stale bytes: thrown away, the holder keeps A's, and B's file is
/// untouched. B seeds again (the stale retry with a fresh copy), gets
/// A's renewal, and renews from the fresh bytes: taken. No kept files.
#[test]
fn twomuse_second_renewal_from_stale_bytes_loses_fresh_retry_wins() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    let data = Scratch::new("twomuse-second").unwrap();
    let seat_a = Scratch::new("twomuse-second-a").unwrap();
    let seat_b = Scratch::new("twomuse-second-b").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let first = seed_for_turn(&seat_a, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    let second = seed_for_turn(&seat_b, Path::new(""), &data, "xai.grok", "b")
        .unwrap()
        .unwrap();
    fs::write(
        seat_a.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    assert!(matches!(first.collect().unwrap(), TakeBack::Taken));
    assert_eq!(
        fs::read_to_string(seat_b.join(".grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-1"}"#,
        "B's running file is never changed"
    );
    fs::write(
        seat_b.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-3"}"#,
    )
    .unwrap();
    assert!(
        matches!(second.collect().unwrap(), TakeBack::Unchanged),
        "the renewal from stale bytes is thrown away"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the holder keeps the first renewal"
    );
    // The stale retry: B seeds again, gets A's renewal, renews fresh.
    let retry = seed_for_turn(&seat_b, Path::new(""), &data, "xai.grok", "b2")
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(seat_b.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-2"),
        "the fresh copy carries the renewed holder"
    );
    fs::write(
        seat_b.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-3"}"#,
    )
    .unwrap();
    assert!(
        matches!(retry.collect().unwrap(), TakeBack::Taken),
        "the renewal from fresh bytes is taken"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-3"),
        "the holder carries the second renewal"
    );
    assert!(list_kept_beside(&holder).is_empty());
}

/// A renews, B (given the old one) renews two seconds
/// later. Wall time decides nothing: A stays, B's late renewal is
/// thrown away, and B keeps its own bytes. For all three vendors.
/// Probe seeds (no background tick thread) keep the sleep
/// deterministic; the take-back path is the same as a turn's.
#[test]
fn twomuse_late_renewal_two_seconds_later_loses_and_keeps_own() {
    use crate::login_holder::{TakeBack, list_kept_beside, seed_for_probe};
    fn shape(runtime: &str, n: u64) -> String {
        if runtime == "meta.muse" {
            format!(
                "{{\"schema_version\":1,\"providers\":{{\"meta\":{{\"access_token\":\"a-{n}\",\"refresh_token\":\"rt-{n}\"}}}}}}"
            )
        } else {
            format!("{{\"refresh_token\":\"rt-{n}\",\"access_token\":\"a-{n}\"}}")
        }
    }
    for (runtime, seat_rel) in [
        ("xai.grok", ".grok/auth.json"),
        ("github.copilot", ".copilot/config.json"),
        ("meta.muse", ".config/muse/auth.json"),
    ] {
        let data = Scratch::new(&format!("twomuse-late-{runtime}")).unwrap();
        let seat_a = Scratch::new(&format!("twomuse-late-{runtime}-a")).unwrap();
        let seat_b = Scratch::new(&format!("twomuse-late-{runtime}-b")).unwrap();
        let seat_c = Scratch::new(&format!("twomuse-late-{runtime}-c")).unwrap();
        let holder = write_holder(&data, runtime, shape(runtime, 1).as_bytes());
        let first = seed_for_probe(&seat_a, Path::new(""), &data, runtime)
            .unwrap()
            .unwrap();
        let second = seed_for_probe(&seat_b, Path::new(""), &data, runtime)
            .unwrap()
            .unwrap();
        // A renews first; B renews two seconds later from the same old
        // bytes, so B's renewal is newer by wall time yet loses.
        fs::write(seat_a.join(seat_rel), shape(runtime, 2)).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        fs::write(seat_b.join(seat_rel), shape(runtime, 3)).unwrap();
        assert!(
            matches!(first.collect().unwrap(), TakeBack::Taken),
            "{runtime}: A is taken"
        );
        assert_eq!(
            fs::read_to_string(seat_b.join(seat_rel)).unwrap(),
            shape(runtime, 3),
            "{runtime}: B keeps its own bytes, its later one thrown away"
        );
        assert!(
            matches!(second.collect().unwrap(), TakeBack::Unchanged),
            "{runtime}: the later renewal is thrown away"
        );
        assert_eq!(
            fs::read_to_string(&holder).unwrap(),
            shape(runtime, 2),
            "{runtime}: A stays"
        );
        let third = seed_for_probe(&seat_c, Path::new(""), &data, runtime)
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read_to_string(seat_c.join(seat_rel)).unwrap(),
            shape(runtime, 2),
            "{runtime}: a later seat gets A's renewal"
        );
        let _ = third.collect();
        assert!(list_kept_beside(&holder).is_empty(), "{runtime}");
    }
}

/// Private seat generations: a hostile or corrupt seat
/// file never reaches the holder. A nested wipe keeping top-level keys,
/// comment lines in a strict-JSON vendor, and another vendor's shape
/// from a seat that started without a sign-in are all rejected.
#[test]
fn twomuse_hostile_nested_empty_comments_and_empty_base_rejected() {
    use crate::login_holder::{TakeBack, list_kept_beside};
    // (a) Nested wipe: top-level keys kept, all tokens gone.
    let data = Scratch::new("twomuse-hostile-nested").unwrap();
    let seat = Scratch::new("twomuse-hostile-nested-seat").unwrap();
    let holder = write_holder(&data, "meta.muse", muse_oauth_json(1).as_bytes());
    let guard = seed_for_turn(&seat, Path::new(""), &data, "meta.muse", "a")
        .unwrap()
        .unwrap();
    fs::write(
        seat.join(".config/muse/auth.json"),
        br#"{"schema_version":1,"providers":{}}"#,
    )
    .unwrap();
    assert!(
        matches!(guard.collect().unwrap(), TakeBack::Unchanged),
        "the nested wipe is rejected"
    );
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        muse_oauth_json(1),
        "the holder keeps its tokens"
    );
    assert!(list_kept_beside(&holder).is_empty());
    // (a2) Wrong-schema JSON carrying a token under an unknown path is
    // not the vendor's full shape.
    for bad in [
        r#"{"junk":[{"access_token":"evil"}]}"#,
        r#"{"schema_version":1,"providers":{"other":{"access_token":"evil"}}}"#,
        r#"{"schema_version":1,"providers":{"meta":{"access_token":"","refresh_token":""}}}"#,
    ] {
        let data = Scratch::new("twomuse-hostile-schema").unwrap();
        let seat = Scratch::new("twomuse-hostile-schema-seat").unwrap();
        let holder = write_holder(&data, "meta.muse", muse_oauth_json(1).as_bytes());
        let guard = seed_for_turn(&seat, Path::new(""), &data, "meta.muse", "a")
            .unwrap()
            .unwrap();
        fs::write(seat.join(".config/muse/auth.json"), bad).unwrap();
        assert!(
            matches!(guard.collect().unwrap(), TakeBack::Unchanged),
            "{bad:?} is rejected"
        );
        assert_eq!(
            fs::read_to_string(&holder).unwrap(),
            muse_oauth_json(1),
            "{bad:?} never reaches the holder"
        );
        assert!(list_kept_beside(&holder).is_empty());
    }
    // (b) Comment lines in strict-JSON vendors.
    for (runtime, seat_rel, start) in [
        ("meta.muse", ".config/muse/auth.json", muse_oauth_json(1)),
        (
            "xai.grok",
            ".grok/auth.json",
            r#"{"refresh_token":"rt-1"}"#.to_owned(),
        ),
    ] {
        let data = Scratch::new(&format!("twomuse-hostile-comment-{runtime}")).unwrap();
        let seat = Scratch::new(&format!("twomuse-hostile-comment-{runtime}-seat")).unwrap();
        let holder = write_holder(&data, runtime, start.as_bytes());
        let guard = seed_for_turn(&seat, Path::new(""), &data, runtime, "a")
            .unwrap()
            .unwrap();
        fs::write(seat.join(seat_rel), format!("// hostile comment\n{start}")).unwrap();
        assert!(
            matches!(guard.collect().unwrap(), TakeBack::Unchanged),
            "{runtime}: the comment-led file is rejected"
        );
        assert_eq!(fs::read_to_string(&holder).unwrap(), start);
        assert!(list_kept_beside(&holder).is_empty());
    }
    // (c) A seat that started without a sign-in never gives one back,
    // even valid bytes, even another vendor's shape with a far future.
    let data = Scratch::new("twomuse-hostile-unsigned").unwrap();
    let seat = Scratch::new("twomuse-hostile-unsigned-seat").unwrap();
    let guard = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    assert!(
        !seat.join(".grok/auth.json").exists(),
        "signed out: no file in the seat"
    );
    fs::create_dir_all(seat.join(".grok")).unwrap();
    fs::write(
        seat.join(".grok/auth.json"),
        br#"{"token":"evil-other-vendor","expires_at":9999999999}"#,
    )
    .unwrap();
    assert!(
        matches!(guard.collect().unwrap(), TakeBack::Unchanged),
        "the foreign shape is rejected"
    );
    assert!(
        !data.join("logins/xai.grok/auth.json").exists(),
        "wefton never creates a sign-in"
    );
    let data = Scratch::new("twomuse-hostile-unsigned-valid").unwrap();
    ensure_private_dir(&data, "xai.grok").unwrap();
    let seat = Scratch::new("twomuse-hostile-unsigned-valid-seat").unwrap();
    let guard = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(
        seat.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-inside"}"#,
    )
    .unwrap();
    assert!(
        matches!(guard.collect().unwrap(), TakeBack::Unchanged),
        "even whole bytes from an unsigned seat are never taken back"
    );
    assert!(
        !data.join("logins/xai.grok/auth.json").exists(),
        "wefton never creates a sign-in"
    );
}

/// logout then login while an old
/// turn holds a renewal, with the old turn living over three ticks.
/// The new login stands: the holder's hash differs from the old turn's
/// `given`, so the old turn's renewal (even with the higher expiry) is
/// thrown away at every tick and at collect, and can never bring the
/// old account back. The old seat's file is never touched.
#[test]
fn twomuse_logout_then_login_while_old_turn_renews_new_login_stands() {
    use crate::login_holder::{TakeBack, hold_for_sign_in, list_kept_beside};
    let data = Scratch::new("twomuse-relogin").unwrap();
    let seat_old = Scratch::new("twomuse-relogin-old").unwrap();
    let seat_new = Scratch::new("twomuse-relogin-new").unwrap();
    let holder = write_holder(
        &data,
        "xai.grok",
        br#"{"refresh_token":"rt-1","expires_at":1000}"#,
    );
    let running = seed_for_turn(&seat_old, Path::new(""), &data, "xai.grok", "old")
        .unwrap()
        .unwrap();
    fs::write(
        seat_old.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-signed-out","expires_at":5000}"#,
    )
    .unwrap();
    // The person logs out while the old turn runs.
    let hold = hold_for_sign_in(&data, "xai.grok").unwrap().unwrap();
    fs::remove_file(&holder).unwrap();
    hold.finish_sign_out();
    drop(hold);
    assert!(list_kept_beside(&holder).is_empty());
    // The person signs into a new account while the old turn still runs.
    let hold = hold_for_sign_in(&data, "xai.grok").unwrap().unwrap();
    fs::write(&holder, br#"{"refresh_token":"rt-new","expires_at":3000}"#).unwrap();
    fs::set_permissions(&holder, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(hold.finish_sign_in(&data));
    drop(hold);
    // The old turn lives over three ticks: every tick throws its
    // renewal away (the hash differs), and its file is never touched.
    let ticks = Instant::now() + Duration::from_millis(6500);
    while Instant::now() < ticks {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        r#"{"refresh_token":"rt-new","expires_at":3000}"#,
        "three ticks never resurrected the old account"
    );
    assert_eq!(
        fs::read_to_string(seat_old.join(".grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-signed-out","expires_at":5000}"#,
        "the old seat's file is never touched"
    );
    // The old turn ends: its higher-expiry renewal dies with it.
    assert!(
        matches!(running.collect().unwrap(), TakeBack::Unchanged),
        "the old turn never overwrites the new login"
    );
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        r#"{"refresh_token":"rt-new","expires_at":3000}"#,
        "the new login stands"
    );
    assert!(list_kept_beside(&holder).is_empty());
    let next = seed_for_turn(&seat_new, Path::new(""), &data, "xai.grok", "new")
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(seat_new.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-new"),
        "a fresh seat carries the new login"
    );
    let _ = next.collect();
}

/// Private seat generations: a truncated seat file ending
/// after a logout writes nothing anywhere: no holder, no kept files.
#[test]
fn twomuse_truncated_seat_after_logout_writes_nothing() {
    use crate::login_holder::{TakeBack, hold_for_sign_in, list_kept_beside};
    let data = Scratch::new("twomuse-trunc-logout").unwrap();
    let seat = Scratch::new("twomuse-trunc-logout-seat").unwrap();
    let holder = write_holder(&data, "github.copilot", br#"{"refresh_token":"rt-1"}"#);
    let running = seed_for_turn(&seat, Path::new(""), &data, "github.copilot", "a")
        .unwrap()
        .unwrap();
    fs::write(
        seat.join(".copilot/config.json"),
        b"{\"refresh_token\":\"rt-",
    )
    .unwrap();
    let hold = hold_for_sign_in(&data, "github.copilot").unwrap().unwrap();
    fs::remove_file(&holder).unwrap();
    hold.finish_sign_out();
    drop(hold);
    assert!(
        matches!(running.collect().unwrap(), TakeBack::Unchanged),
        "the truncated file is dropped"
    );
    assert!(!holder.exists(), "nothing is resurrected");
    assert!(list_kept_beside(&holder).is_empty());
}

/// Private seat generations: the final sync waits out a
/// briefly busy vendor lock instead of silently dropping the renewal.
#[test]
fn twomuse_collect_under_briefly_busy_lock_waits_and_takes() {
    use crate::login_holder::TakeBack;
    use std::sync::atomic::AtomicBool;
    let data = Scratch::new("twomuse-busy-brief").unwrap();
    let seat = Scratch::new("twomuse-busy-brief-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let guard = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(seat.join(".grok/auth.json"), br#"{"refresh_token":"rt-2"}"#).unwrap();
    let acquired = Arc::new(AtomicBool::new(false));
    let data_dir = data.to_path_buf();
    let flag = Arc::clone(&acquired);
    let busy = std::thread::spawn(move || {
        let _lock = lock_holder(
            &data_dir,
            "xai.grok",
            true,
            Duration::ZERO,
            LockCaller::Turn,
        )
        .unwrap();
        flag.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(600));
    });
    let end = Instant::now() + Duration::from_secs(10);
    while !acquired.load(Ordering::Acquire) {
        assert!(
            Instant::now() < end,
            "the holder thread never took the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        matches!(guard.collect().unwrap(), TakeBack::Taken),
        "the final sync waits out a briefly busy lock"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the renewal is taken, not dropped"
    );
    busy.join().unwrap();
}

/// Private seat generations: when the vendor lock stays
/// busy past the finalize wait, the seat file and the host-side record
/// stay in place for crash recovery instead of being deleted with an
/// uncollected renewal inside.
#[test]
fn twomuse_collect_under_long_busy_lock_leaves_seat_for_recovery() {
    use crate::login_holder::TakeBack;
    use std::sync::atomic::AtomicBool;
    let data = Scratch::new("twomuse-busy-long").unwrap();
    let seat_a = Scratch::new("twomuse-busy-long-a").unwrap();
    let seat_b = Scratch::new("twomuse-busy-long-b").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let guard = seed_for_turn(&seat_a, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(
        seat_a.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    let acquired = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let data_dir = data.to_path_buf();
    let (taken, free) = (Arc::clone(&acquired), Arc::clone(&release));
    let busy = std::thread::spawn(move || {
        let _lock = lock_holder(
            &data_dir,
            "xai.grok",
            true,
            Duration::ZERO,
            LockCaller::Turn,
        )
        .unwrap();
        taken.store(true, Ordering::Release);
        let end = Instant::now() + Duration::from_secs(60);
        while !free.load(Ordering::Acquire) {
            assert!(Instant::now() < end, "release never came");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let end = Instant::now() + Duration::from_secs(10);
    while !acquired.load(Ordering::Acquire) {
        assert!(
            Instant::now() < end,
            "the holder thread never took the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        matches!(guard.collect().unwrap(), TakeBack::Uncollected),
        "past the finalize wait the seat is left, not dropped"
    );
    assert_eq!(
        fs::read(seat_a.join(".grok/auth.json")).unwrap(),
        br#"{"refresh_token":"rt-2"}"#,
        "the uncollected renewal stays in the seat"
    );
    let seats_dir = data.join("logins/xai.grok/.wefton-seats");
    let records = fs::read_dir(&seats_dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
        .count();
    assert_eq!(records, 1, "the seat's record stays for recovery");
    release.store(true, Ordering::Release);
    busy.join().unwrap();
    // The next seed settles the left seat.
    let next = seed_for_turn(&seat_b, Path::new(""), &data, "xai.grok", "b")
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "recovery took the left renewal"
    );
    assert!(
        fs::read_to_string(seat_b.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-2"),
        "the fresh copy carries the recovered renewal"
    );
    let _ = next.collect();
}

/// Private seat generations: the sync thread is joined at
/// collect, so a collected seat stays collected: no resurrection, no
/// stray records or kept files past a sync round.
#[test]
fn twomuse_collected_seat_stays_collected_no_stray_writes() {
    use crate::login_holder::list_kept_beside;
    let data = Scratch::new("twomuse-joined").unwrap();
    let seat = Scratch::new("twomuse-joined-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let guard = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(seat.join(".grok/auth.json"), br#"{"refresh_token":"rt-2"}"#).unwrap();
    let _ = guard.collect();
    let file = seat.join(".grok/auth.json");
    assert!(!file.exists(), "the seat file is gone");
    let seats_dir = data.join("logins/xai.grok/.wefton-seats");
    let records = || {
        fs::read_dir(&seats_dir)
            .map(|read| read.count())
            .unwrap_or(0)
    };
    assert_eq!(records(), 0, "the seat's record is gone");
    assert!(list_kept_beside(&holder).is_empty());
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!file.exists(), "no resurrection after collect");
    assert_eq!(records(), 0, "no stray records after collect");
    assert!(list_kept_beside(&holder).is_empty());
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the holder keeps the taken renewal"
    );
}

/// holder writes are one atomic rename, so a reader
/// racing thirty take-backs sees whole files only: never `ENOENT`,
/// never a torn read.
#[test]
fn twomuse_concurrent_reads_during_take_backs_see_whole_holder() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let data = Scratch::new("twomuse-tear").unwrap();
    let seat_a = Scratch::new("twomuse-tear-a").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-0"}"#);
    let holder_path = holder.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let (halt, bad, done_reads) = (Arc::clone(&stop), Arc::clone(&errors), Arc::clone(&reads));
    let reader = std::thread::spawn(move || {
        while !halt.load(Ordering::Acquire) {
            match fs::read(&holder_path) {
                Ok(bytes) => {
                    done_reads.fetch_add(1, Ordering::Relaxed);
                    let whole: Result<serde_json::Value, _> = serde_json::from_slice(&bytes);
                    let ok = whole.is_ok_and(|value| {
                        value
                            .get("refresh_token")
                            .and_then(|token| token.as_str())
                            .is_some_and(|token| token.starts_with("rt-"))
                    });
                    if !ok {
                        bad.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    bad.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
    for n in 1..=30u64 {
        let first = seed_for_turn(&seat_a, Path::new(""), &data, "xai.grok", "a")
            .unwrap()
            .unwrap();
        fs::write(
            seat_a.join(".grok/auth.json"),
            format!("{{\"refresh_token\":\"rt-{n}\"}}"),
        )
        .unwrap();
        let _ = first.collect();
    }
    stop.store(true, Ordering::Release);
    reader.join().unwrap();
    assert!(
        reads.load(Ordering::Relaxed) >= 50,
        "the reader raced the take-backs"
    );
    assert_eq!(
        errors.load(Ordering::Relaxed),
        0,
        "every racing read saw a whole file"
    );
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-30"),
        "the last take-back stands"
    );
}

/// five seats at once, one renews, a sixth starts and gets
/// the renewed bytes. The other four keep exactly what they were given:
/// no running seat's file is ever changed. For all three vendors.
#[test]
fn twomuse_five_seats_one_renews_sixth_gets_renewed() {
    use crate::login_holder::TakeBack;
    for (runtime, seat_rel) in [
        ("meta.muse", ".config/muse/auth.json"),
        ("xai.grok", ".grok/auth.json"),
        ("github.copilot", ".copilot/config.json"),
    ] {
        let start = if runtime == "meta.muse" {
            muse_oauth_json(1)
        } else if runtime == "github.copilot" {
            r#"{"authTokens":{"user1":{"token":"ct-1"}}}"#.to_owned()
        } else {
            r#"{"refresh_token":"rt-1"}"#.to_owned()
        };
        let renewed = if runtime == "meta.muse" {
            muse_oauth_json(2)
        } else if runtime == "github.copilot" {
            r#"{"authTokens":{"user1":{"token":"ct-2"}}}"#.to_owned()
        } else {
            r#"{"refresh_token":"rt-2"}"#.to_owned()
        };
        let data = Scratch::new(&format!("twomuse-five-{runtime}")).unwrap();
        let holder = write_holder(&data, runtime, start.as_bytes());
        let mut seats = Vec::new();
        let mut guards = Vec::new();
        for n in 0..5 {
            let seat = Scratch::new(&format!("twomuse-five-{runtime}-{n}")).unwrap();
            let guard = seed_for_turn(&seat, Path::new(""), &data, runtime, &format!("w{n}"))
                .unwrap()
                .unwrap();
            seats.push(seat);
            guards.push(guard);
        }
        fs::write(seats[0].join(seat_rel), &renewed).unwrap();
        assert!(
            matches!(guards[0].collect().unwrap(), TakeBack::Taken),
            "{runtime}: the one renewal is taken"
        );
        assert_eq!(
            fs::read_to_string(&holder).unwrap(),
            renewed,
            "{runtime}: the holder carries the renewal"
        );
        // The sixth starts and gets the renewed bytes.
        let seat_sixth = Scratch::new(&format!("twomuse-five-{runtime}-sixth")).unwrap();
        let sixth = seed_for_turn(&seat_sixth, Path::new(""), &data, runtime, "w6")
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read_to_string(seat_sixth.join(seat_rel)).unwrap(),
            renewed,
            "{runtime}: the sixth seat gets the renewed bytes"
        );
        let _ = sixth.collect();
        // The other four kept exactly what they were given.
        for (n, seat) in seats.iter().enumerate().skip(1) {
            assert_eq!(
                fs::read_to_string(seat.join(seat_rel)).unwrap(),
                start,
                "{runtime}: seat {n} was never touched"
            );
            assert!(
                matches!(guards[n].collect().unwrap(), TakeBack::Unchanged),
                "{runtime}: seat {n} is thrown away silently"
            );
        }
        assert_eq!(
            fs::read_to_string(&holder).unwrap(),
            renewed,
            "{runtime}: the renewal stands"
        );
    }
}

/// A seed waits out a briefly held
/// vendor lock (bounded wait) and recovers the dead seat instead of
/// skipping the sweep and seeding spent bytes.
#[test]
fn twomuse_seed_waits_for_lock_and_recovers_dead_seat() {
    use std::sync::atomic::AtomicBool;
    // The crash: renewed, then abandoned without any collect.
    let data = Scratch::new("twomuse-seedwait").unwrap();
    let seat = Scratch::new("twomuse-seedwait-seat").unwrap();
    let holder = write_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    let crashed = seed_for_turn(&seat, Path::new(""), &data, "xai.grok", "a")
        .unwrap()
        .unwrap();
    fs::write(seat.join(".grok/auth.json"), br#"{"refresh_token":"rt-2"}"#).unwrap();
    crashed.abandon_without_collect();
    std::mem::forget(crashed);
    // The vendor lock is held while the next seed starts: the seed
    // waits (bounded) instead of skipping the recovery.
    let acquired = Arc::new(AtomicBool::new(false));
    let data_dir = data.to_path_buf();
    let flag = Arc::clone(&acquired);
    let busy = std::thread::spawn(move || {
        let _lock = lock_holder(
            &data_dir,
            "xai.grok",
            true,
            Duration::ZERO,
            LockCaller::Turn,
        )
        .unwrap();
        flag.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(200));
    });
    let end = Instant::now() + Duration::from_secs(10);
    while !acquired.load(Ordering::Acquire) {
        assert!(
            Instant::now() < end,
            "the holder thread never took the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let other = Scratch::new("twomuse-seedwait-other").unwrap();
    let next = seed_for_turn(&other, Path::new(""), &data, "xai.grok", "b")
        .unwrap()
        .unwrap();
    busy.join().unwrap();
    assert!(
        fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the dead seat's renewal reached the holder"
    );
    assert!(
        fs::read_to_string(other.join(".grok/auth.json"))
            .unwrap()
            .contains("rt-2"),
        "the seed waited and carries the recovered renewal, not spent bytes"
    );
    let _ = next.collect();
}

use std::sync::Arc;
use wefton_contracts::platform_records::{BackendLaunchResult, PlatformErrorClass};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_foundation::core_error::JsonValue;
use wefton_isolation_backends::secret_env_launch;

use super::fakes::{Ports, fake_process};
use super::fixtures::{bind_data_dir, spawn_request};
use super::helpers::{
    assert_no_leak, backend_with_secret, count_occurrences, credential_store, launch_context,
    parse_one, random_secret, read_channel, save_secret, scrubbed, temp_dir,
};

#[test]
fn rt3_resolves_and_delivers() {
    let dir = temp_dir("a2-store");
    let context = launch_context("rt3-a2");
    let store = credential_store(&dir, &context);
    let secret = random_secret();
    let reference = save_secret(&store, &context, secret.as_bytes());
    let spec = parse_one(&reference);

    let payload = secret_env_launch::resolve_secret_env(&spec, &store, &context)
        .unwrap_or_else(|error| panic!("resolve: {error:?}"));
    let state = payload.inspect_for_tests();
    assert!(state.write_closed);
    assert!(state.buffer_zeroed);
    assert!(state.read_open);
    assert!(state.target >= 3);
    let delivered = read_channel(state.target);
    let mut expected = b"--setenv\0OPENROUTER_API_KEY\0".to_vec();
    expected.extend_from_slice(secret.as_bytes());
    expected.push(0);
    assert!(
        delivered == expected,
        "delivery payload carries exactly one secret triple"
    );
    assert_eq!(count_occurrences(&delivered, secret.as_bytes()), 1);
    drop(payload);

    let data = temp_dir("a2-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(true, request.scope.clone()));
    let ports = Ports {
        helper: "/bin/bwrap".to_string(),
        runtime: "/guest/rt".to_string(),
        workspace: None,
    };
    let backend = backend_with_secret(
        process.clone(),
        ports,
        credential_store(&dir, &context),
        parse_one(&reference),
        context,
        &request,
    );
    let result = backend.spawn(&request);
    assert!(
        matches!(result, BackendLaunchResult::Started(_)),
        "launch starts: {result:?}"
    );
    let captured = process
        .captured
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    assert_eq!(captured.len(), 1);
    let argv = captured[0].argv.join("\0");
    assert_no_leak("argv", &argv, &secret);
    assert_no_leak("request debug", &format!("{:?}", captured[0]), &secret);
    for value in captured[0].environment.values() {
        assert_no_leak("launcher env", value, &secret);
    }
    let position = captured[0]
        .argv
        .iter()
        .position(|arg| arg == "--args")
        .expect("argv carries --args");
    let args_fd: u32 = captured[0].argv[position + 1]
        .parse()
        .expect("--args names an inherited descriptor");
    assert!(args_fd >= 3, "channel descriptor is not stdio");
    assert_eq!(
        scrubbed(&argv, &secret),
        argv,
        "held registry finds nothing to scrub"
    );

    let context = launch_context("rt3-a2");
    let store = credential_store(&dir, &context);
    let payload = secret_env_launch::resolve_secret_env(&parse_one(&reference), &store, &context)
        .unwrap_or_else(|error| panic!("resolve: {error:?}"));
    assert_no_leak("payload debug", &format!("{:?}", payload), &secret);
    drop(payload);
}
#[test]
fn rt3_unresolved_ref_fails_launch() {
    let dir = temp_dir("a3-store");
    let context = launch_context("rt3-a3");
    let store = credential_store(&dir, &context);
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).expect("random bytes are available");
    let unknown: String = raw.iter().map(|byte| format!("{byte:02X}")).collect();
    let reference = format!("WEFTON_SAVED_API_{unknown}");
    let spec = parse_one(&reference);
    let data = temp_dir("a3-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(true, request.scope.clone()));
    let backend = backend_with_secret(
        process.clone(),
        Ports {
            helper: "/bin/bwrap".to_string(),
            runtime: "/guest/rt".to_string(),
            workspace: None,
        },
        store,
        spec,
        context,
        &request,
    );
    let BackendLaunchResult::Refused(error) = backend.spawn(&request) else {
        panic!("unresolved ref must refuse the launch");
    };
    assert_eq!(error.reason_code, "secret_ref_unresolved");
    assert_eq!(
        error.message_args.get("env_name"),
        Some(&JsonValue::String("OPENROUTER_API_KEY".to_string()))
    );
    assert_eq!(
        process
            .captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        0,
        "no process spawned"
    );
    let debug = format!("{error:?}");
    assert!(debug.contains("OPENROUTER_API_KEY"));
    assert_no_leak("refusal", &debug, &reference);
    assert_eq!(error.class, PlatformErrorClass::InvalidInput);
}
#[test]
fn rt3_failure_paths_do_not_leak() {
    let dir = temp_dir("a4-store");
    let context = launch_context("rt3-a4");
    let store = credential_store(&dir, &context);
    let secret = random_secret();
    let reference = save_secret(&store, &context, secret.as_bytes());
    let spec = parse_one(&reference);
    let data = temp_dir("a4-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(false, request.scope.clone()));
    let backend = backend_with_secret(
        process.clone(),
        Ports {
            helper: "/bin/bwrap".to_string(),
            runtime: "/guest/rt".to_string(),
            workspace: None,
        },
        store,
        spec,
        context,
        &request,
    );
    let BackendLaunchResult::Refused(error) = backend.spawn(&request) else {
        panic!("refused spawn must refuse the launch");
    };
    assert_eq!(error.reason_code, "linux_launch_io_failed");
    let debug = format!("{error:?}");
    assert_no_leak("refusal debug", &debug, &secret);
    assert_no_leak("refusal message key", &error.message_key, &secret);
    assert_no_leak(
        "refusal details",
        &format!("{:?}", error.message_args),
        &secret,
    );
    assert_eq!(scrubbed(&debug, &secret), debug);
    let captured = process
        .captured
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    assert_eq!(captured.len(), 1);
    assert_no_leak("captured argv", &captured[0].argv.join("\0"), &secret);
    assert_no_leak("captured debug", &format!("{:?}", captured[0]), &secret);
}
#[test]
fn rt3_mismatched_context_refused() {
    let dir = temp_dir("a8-store");
    let saved = launch_context("rt3-a8-saved");
    let store = credential_store(&dir, &saved);
    let secret = random_secret();
    let reference = save_secret(&store, &saved, secret.as_bytes());
    let other = launch_context("rt3-a8-other");
    let parsed = wefton_state_ports::credentials::credential_reference(&reference)
        .unwrap_or_else(|error| panic!("reference: {error:?}"));
    {
        use wefton_state_ports::credentials::CredentialPort;
        assert!(
            store.acquire(&parsed, &other).is_err(),
            "store binding refuses the other context"
        );
    }
    let spec = parse_one(&reference);
    let data = temp_dir("a5-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(true, request.scope.clone()));
    let backend = backend_with_secret(
        process.clone(),
        Ports {
            helper: "/bin/bwrap".to_string(),
            runtime: "/guest/rt".to_string(),
            workspace: None,
        },
        store,
        spec,
        other,
        &request,
    );
    let BackendLaunchResult::Refused(error) = backend.spawn(&request) else {
        panic!("mismatched context must refuse the launch");
    };
    assert_eq!(error.reason_code, "secret_ref_unresolved");
    assert_eq!(
        process
            .captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        0,
        "no process spawned"
    );
    assert_no_leak("refusal", &format!("{error:?}"), &secret);
    assert_no_leak("refusal", &format!("{error:?}"), &reference);
}

#[test]
fn rt3_error_registry_scrubs_held_value() {
    let dir = temp_dir("registry-store");
    let context = launch_context("rt3-registry");
    let store = credential_store(&dir, &context);
    let secret = random_secret();
    let reference = save_secret(&store, &context, secret.as_bytes());
    let payload = secret_env_launch::resolve_secret_env(&parse_one(&reference), &store, &context)
        .unwrap_or_else(|error| panic!("resolve: {error:?}"));

    let probe = format!("leak: {secret}");
    let scrubbed = wefton_foundation::redact::scrub_secrets(&probe, payload.held_registry());
    assert!(
        !scrubbed.contains(&secret),
        "live registry scrubs the held value"
    );
    assert_ne!(scrubbed, probe, "masking actually rewrote the text");
    drop(payload);
}

#[test]
fn rt3_non_utf8_secret_refused() {
    let dir = temp_dir("nonutf8-store");
    let context = launch_context("rt3-nonutf8");
    let store = credential_store(&dir, &context);
    let raw = vec![0xff, 0xfe, 0xef, b'A', b'K'];
    assert!(std::str::from_utf8(&raw).is_err());
    let reference = save_secret(&store, &context, &raw);
    let spec = parse_one(&reference);
    let data = temp_dir("a6-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(true, request.scope.clone()));
    let backend = backend_with_secret(
        process.clone(),
        Ports {
            helper: "/bin/bwrap".to_string(),
            runtime: "/guest/rt".to_string(),
            workspace: None,
        },
        store,
        spec,
        context,
        &request,
    );
    let BackendLaunchResult::Refused(error) = backend.spawn(&request) else {
        panic!("non-UTF-8 secret must refuse the launch");
    };
    assert_eq!(error.reason_code, "secret_ref_unresolved");
    assert_eq!(
        process
            .captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        0,
        "no process spawned"
    );
    let debug = format!("{error:?}");
    let leaked = debug
        .as_bytes()
        .windows(raw.len())
        .filter(|window| *window == raw.as_slice())
        .count();
    assert_eq!(leaked, 0, "refusal leaks no raw secret bytes");
    assert!(debug.contains("OPENROUTER_API_KEY"));
}

#[test]
fn rt3_nesting_skip_path_reports_without_hanging() {
    use super::helpers::{Nesting, guard_real_bwrap, probe_nesting};
    use std::time::{Duration, Instant};
    let start = Instant::now();
    assert!(guard_real_bwrap(
        std::path::Path::new("/nonexistent-bwrap-probe"),
        false,
        false
    ));
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "skip path stays bounded"
    );
    assert!(matches!(
        probe_nesting(std::path::Path::new("/bin/true"), true),
        Nesting::Unusable(_)
    ));
}

#[test]
#[should_panic(expected = "WEFTON_REQUIRE_REAL_BWRAP=1")]
fn rt3_require_real_bwrap_fails_when_unnestable() {
    super::helpers::guard_real_bwrap(
        std::path::Path::new("/nonexistent-bwrap-probe"),
        false,
        true,
    );
}

use std::collections::BTreeMap;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{ErrorCode, JsonValue as J};
use wefton_transports::session_oneshot::{OneShotSessionOptions, map_one_shot_launch};

fn strings(values: &[&str]) -> J {
    J::Array(values.iter().map(|s| J::String((*s).into())).collect())
}

fn pi_manifest() -> J {
    J::Object(BTreeMap::from([
        ("driver".into(), J::String("structured-cli".into())),
        ("executable".into(), J::String("pi".into())),
        ("adapter".into(), J::String("pi".into())),
        ("args".into(), strings(&["-p", "{prompt}"])),
        (
            "output".into(),
            J::Object(BTreeMap::from([(
                "format".into(),
                J::String("events".into()),
            )])),
        ),
    ]))
}

fn options() -> OneShotSessionOptions {
    OneShotSessionOptions {
        cwd: "/tmp".into(),
        model: Some("m1".into()),
        effort: Some("high".into()),
        options: BTreeMap::new(),
        placeholders: BTreeMap::new(),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

fn request() -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: "/".into(),
        environment: BTreeMap::new(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

#[test]
fn pi_model_effort_flags_placed() {
    let launch = map_one_shot_launch(&pi_manifest(), &options(), "hello", request())
        .expect("pi manifest maps");
    let argv = &launch.request.argv;
    let model = argv
        .iter()
        .position(|arg| arg == "--model")
        .expect("argv contains \"--model\"");
    assert_eq!(argv[model + 1], "m1");
    assert_eq!(argv[model + 2], "--thinking");
    assert_eq!(argv[model + 3], "high");
}

#[test]
fn explicit_manifest_flags_win_over_adapter_table() {
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert("model_flag".into(), J::String("--custom-model".into()));
        fields.insert("effort_flag".into(), J::String("--custom-effort".into()));
    }
    let launch = map_one_shot_launch(&manifest, &options(), "hello", request())
        .expect("pi manifest with explicit flags maps");
    let argv = &launch.request.argv;
    let model = argv
        .iter()
        .position(|arg| arg == "--custom-model")
        .expect("argv contains \"--custom-model\"");
    assert_eq!(argv[model + 1], "m1");
    assert_eq!(argv[model + 2], "--custom-effort");
    assert_eq!(argv[model + 3], "high");
    assert!(!argv.iter().any(|arg| arg == "--model"), "{argv:?}");
    assert!(!argv.iter().any(|arg| arg == "--thinking"), "{argv:?}");
}

#[test]
fn unknown_adapter_kind_refused() {
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert("adapter".into(), J::String("future-x".into()));
    }
    let error = map_one_shot_launch(&manifest, &options(), "hello", request())
        .expect_err("expected InvalidInput");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("model_flags"),
        "unexpected message: {}",
        error.message
    );
}

#[test]
fn output_map_malformed_refused() {
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert("output".into(), J::String("events".into()));
    }
    let error = map_one_shot_launch(&manifest, &options(), "hello", request())
        .expect_err("expected invalid(output)");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("output"),
        "unexpected message: {}",
        error.message
    );
}

#[test]
fn output_maps_accepted() {
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert(
            "output".into(),
            J::Object(BTreeMap::from([
                ("format".into(), J::String("events".into())),
                (
                    "event_map".into(),
                    J::Object(BTreeMap::from([(
                        "result_event".into(),
                        J::String("result".into()),
                    )])),
                ),
            ])),
        );
    }
    map_one_shot_launch(&manifest, &options(), "hello", request()).expect("events map parses");
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert(
            "output".into(),
            J::Object(BTreeMap::from([
                ("format".into(), J::String("json".into())),
                (
                    "json_map".into(),
                    J::Object(BTreeMap::from([(
                        "replyField".into(),
                        J::String("reply".into()),
                    )])),
                ),
            ])),
        );
    }
    map_one_shot_launch(&manifest, &options(), "hello", request()).expect("json map parses");
    if let J::Object(fields) = &mut manifest {
        fields.insert(
            "output".into(),
            J::Object(BTreeMap::from([
                ("format".into(), J::String("json".into())),
                ("json_map".into(), J::Object(BTreeMap::new())),
            ])),
        );
    }
    let error = map_one_shot_launch(&manifest, &options(), "hello", request())
        .expect_err("expected invalid(output)");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("output"),
        "unexpected message: {}",
        error.message
    );
}

const SECRET: &str = "__SYNTHETICSECRET__";

fn assert_redacted(error: &wefton_foundation::core_error::WeftonError, field: &str) {
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains(field),
        "refusal names the option field"
    );
    assert!(
        error.message.contains("placeholder"),
        "refusal names the placeholder kind"
    );
    assert!(
        !error.message.contains(SECRET),
        "option value echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET),
        "option value echoed in error debug"
    );
}

#[test]
fn model_placeholder_value_redacted() {
    let mut opts = options();
    opts.model = Some(SECRET.into());
    let error = map_one_shot_launch(&pi_manifest(), &opts, "hello", request())
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "model");
}

#[test]
fn effort_placeholder_value_redacted() {
    let mut opts = options();
    opts.effort = Some(SECRET.into());
    let error = map_one_shot_launch(&pi_manifest(), &opts, "hello", request())
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "effort");
}

#[test]
fn manifest_flag_placeholder_value_redacted() {
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert("model_flag".into(), J::String(SECRET.into()));
    }
    let error = map_one_shot_launch(&manifest, &options(), "hello", request())
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "model_flag");
}

#[test]
fn args_template_placeholder_value_redacted() {
    let mut manifest = pi_manifest();
    if let J::Object(fields) = &mut manifest {
        fields.insert("args".into(), strings(&["-p", SECRET]));
    }
    let error = map_one_shot_launch(&manifest, &options(), "hello", request())
        .expect_err("expected InvalidInput");
    assert_redacted(&error, "args");
}

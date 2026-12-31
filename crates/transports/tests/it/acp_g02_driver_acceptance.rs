//! ACCEPTANCE:
use wefton_transports::acp_manifest::resume_refusal;

#[test]
fn resume_allowed_when_capability_true_for_full_and_legacy_id() {
    // These runtimes support session/load. Their embedded
    // manifests declare resume=true and
    // the (enforced) helper allows it for full and legacy ids alike.
    assert_eq!(resume_refusal("openai.codex", Some("sess-1")), None);
    assert_eq!(resume_refusal("codex", Some("sess-1")), None);
}
#[test]
fn copilot_resume_data_matches_proven_load_contract() {
    // rt05 proves Copilot session/load works, so its manifest must not
    // declare resume unsupported (data corrected, enforcement stays).
    assert_eq!(resume_refusal("github.copilot", Some("sess-1")), None);
    assert_eq!(resume_refusal("copilot", Some("sess-1")), None);
}

#[test]
fn no_resume_request_never_refused() {
    assert_eq!(resume_refusal("openai.codex", None), None);
    assert_eq!(resume_refusal("unknown.runtime", Some("s")), None);
}

#[test]
fn launch_for_substitutes_and_rejects() {
    use wefton_transports::acp_manifest::{LaunchValues, embedded_manifests, launch_for};
    let muse = embedded_manifests()
        .into_iter()
        .find(|m| m.id == "meta.muse")
        .unwrap();
    let launch = launch_for(
        &muse,
        &LaunchValues {
            effort: Some("high"),
            model: Some("m1"),
        },
    )
    .unwrap();
    assert!(
        launch
            .args
            .iter()
            .any(|a| a.contains("reasoning_effort=high"))
    );
    assert!(!launch.args.iter().any(|a| a.contains("{effort}")));
    let err = launch_for(
        &muse,
        &LaunchValues {
            effort: Some("bogus-secret-tier"),
            model: None,
        },
    )
    .unwrap_err();
    assert_eq!(err.reason, "invalid_effort");
    assert!(!format!("{err}").contains("bogus-secret-tier"));
}

#[test]
fn resume_refusal_for_data_dir_manifest() {
    use wefton_transports::acp_manifest::{
        ManifestSource, parse_manifest, resume_refusal_for_manifest,
    };
    // A data-dir (community) manifest declaring resume=false must refuse
    // session/load through the selected-manifest check.
    let text = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo-legacy"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"x"},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
    let manifest = parse_manifest(text, ManifestSource::DataDir).unwrap();
    assert_eq!(
        resume_refusal_for_manifest(&manifest, Some("s1")),
        Some("acp_resume_unsupported")
    );
    assert_eq!(resume_refusal_for_manifest(&manifest, None), None);
    // Copilot/agy shipped manifests declare the acp_auth check kind.
    for id in ["github.copilot", "google.agy"] {
        let m = wefton_transports::acp_manifest::manifest_for(id).unwrap();
        assert_eq!(m.login.check.kind, "acp_auth", "{id}");
    }
}

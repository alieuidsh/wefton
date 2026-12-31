use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_contracts::usage_records::RuntimeProbeContextInput;
use wefton_transports::session_rpc::{
    NativeRpcProtocolProfile, NativeRpcSessionConfig, ThreadSandbox, native_rpc_can_steer,
};
use wefton_transports::xport_native_rpc::NativeRpcMethods;

#[test]
fn undeclared_steer_is_unavailable() {
    let context = RuntimeProbeContextInput {
        runtime: "runtime".into(),
        version_hash: "version".into(),
        manifest_revision: "revision".into(),
        mode: "mode".into(),
        protocol_version: None,
        os: "os".into(),
        arch: "arch".into(),
        isolation_profile: "isolation".into(),
        auth_principal: "principal".into(),
        model: None,
        effort: None,
    };
    let mut config = NativeRpcSessionConfig {
        profile: NativeRpcProtocolProfile {
            runtime_id: "runtime".into(),
            candidate_id: "candidate".into(),
            protocol_id: "unknown".into(),
            runtime_version: "version".into(),
            binary_hash: "binary".into(),
            schema_hash: "schema".into(),
            manifest_revision: "revision".into(),
            evidence_context: wefton_transports::session_rpc::NativeRpcEvidenceContext::Full(
                context,
            ),
            evidence_ref: "evidence".into(),
            evidence_expires_at: SystemTime::UNIX_EPOCH,
            required_capabilities: Vec::new(),
        },
        command: "runtime".into(),
        argv: Vec::new(),
        cwd: std::env::temp_dir(),
        env: BTreeMap::new(),
        methods: NativeRpcMethods {
            initialize: "initialize".into(),
            initialized: None,
            start_session: "start".into(),
            resume_session: "resume".into(),
            send_turn: "send".into(),
            turn_completed: "complete".into(),
            steer: None,
            interrupt: None,
            compact: None,
        },
        model: None,
        sandbox: ThreadSandbox::ReadOnly,
        approval_policy: "never".into(),
        ephemeral: false,
        effort: None,
        instructions: None,
        thread_overrides: None,
        resume_session_id: None,
        admitted: wefton_transports::session_rpc::reviewed_codex_identity(),
    };
    assert!(!native_rpc_can_steer(&config));
    config.methods.steer = Some(String::new());
    assert!(!native_rpc_can_steer(&config));
    config.methods.steer = Some("declared".into());
    assert!(native_rpc_can_steer(&config));
}

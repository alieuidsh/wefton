//! ACCEPTANCE:

use wefton_foundation::core_error::{ErrorCode, JsonValue};

struct PoisonState;

impl wefton_state_ports::store::StatePorts for PoisonState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("PoisonState::store must not be called")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("PoisonState::audit must not be called")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("PoisonState::filesystem must not be called")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("PoisonState::credentials must not be called")
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        panic!("PoisonState::project_store must not be called")
    }
}

struct PoisonHttp;

impl wefton_execution_ports::http::HttpPort for PoisonHttp {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("PoisonHttp::transfer_from_hosts must not be called")
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("PoisonHttp::transfer must not be called")
    }
}

struct PoisonCredentials;

impl wefton_state_ports::credentials::CredentialPort for PoisonCredentials {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("PoisonCredentials::save must not be called")
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("PoisonCredentials::acquire must not be called")
    }
}

struct PoisonEffects;

impl wefton_feature_ports::intake::EffectAuthorization for PoisonEffects {
    fn authorize_effect(
        &self,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
    ) -> Result<
        wefton_feature_ports::intake::EffectEvidence,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("PoisonEffects::authorize_effect must not be called")
    }
    fn with_effect(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _effect: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        panic!("PoisonEffects::with_effect must not be called")
    }
    fn with_native_writer(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _read_scopes: &[wefton_feature_ports::intake::EffectScope],
        _spawn: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("PoisonEffects::with_native_writer must not be called")
    }
}

fn assert_gateway_refusal(err: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "not supported in this release");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "gateway_not_in_first_release".to_string()
        ))
    );
}

fn effect_evidence() -> wefton_feature_ports::intake::EffectEvidence {
    wefton_feature_ports::intake::EffectEvidence {
        decision_id: "decision-test".to_string(),
        principal: "human:tester".to_string(),
        operation: "gateway.request".to_string(),
        scope: wefton_feature_ports::intake::EffectScope {
            project_id: Some("project".to_string()),
            task_id: None,
            workspace_root: None,
            workspace_identity: None,
            resource: None,
            runtime_id: Some("runtime".to_string()),
            plugin_id: None,
            run_id: Some("run".to_string()),
        },
        authorization_revision: 0,
    }
}

fn gateway_request() -> wefton_models::gateway::GatewayRequest {
    wefton_models::gateway::GatewayRequest {
        run_id: "run".to_string(),
        runtime_id: "runtime".to_string(),
        body: JsonValue::Null,
        effect: effect_evidence(),
    }
}

fn gateway_config() -> wefton_model_rules::gateway_config::GatewayConfig {
    wefton_model_rules::gateway_config::GatewayConfig {
        enabled: false,
        providers: vec![],
        monthly_cap: None,
    }
}

fn gateway_budgets() -> wefton_models::gateway::GatewayBudgets {
    wefton_models::gateway::GatewayBudgets {
        per_provider: vec![],
        monthly: wefton_feature_ports::model_choice::decimal("0").expect("constant zero decimal"),
        api_billed: false,
    }
}

fn launch_context() -> wefton_contracts::usage_records::UsageLaunchContext {
    wefton_contracts::usage_records::UsageLaunchContext {
        effective_os_identity: "test".to_string(),
        launch_context_ref: "test".to_string(),
        credential_reference: None,
        access_requirements: vec![],
    }
}

#[test]
fn load_gateway_config_not_in_first_release() {
    let state = PoisonState;
    let err = wefton_models::gateway::load_gateway_config(&state)
        .expect_err("load_gateway_config refuses");
    assert_gateway_refusal(&err);
}

#[test]
fn execute_gateway_request_not_in_first_release() {
    let request = gateway_request();
    let config = gateway_config();
    let budgets = gateway_budgets();
    let http = PoisonHttp;
    let credentials = PoisonCredentials;
    let context = launch_context();
    let effects = PoisonEffects;
    let err = wefton_models::gateway::execute_gateway_request(
        &request,
        &config,
        &budgets,
        &http,
        &credentials,
        &context,
        &effects,
    )
    .expect_err("execute_gateway_request refuses");
    assert_gateway_refusal(&err);
}

use std::collections::BTreeMap;

use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{
    RegistrationKind, RegistrationStatus, RelaunchAccounting,
};
use wefton_execution_ports::platform as exec;
use wefton_feature_ports::setup as feature;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_setup_rules::i18n::SetupLanguage;
use wefton_state_ports::store::{InsertRecord, StoredRecord};

const COLLECTION: &str = "startup_choice";
const RECORD_ID: &str = "startup";
const FIELD_START: &str = "startAtSignIn";
const FIELD_REVISION: &str = "confirmedChoiceRevision";

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub struct StartupChoice {
    pub start_at_sign_in: bool,
    pub confirmed_choice_revision: u64,
}

pub fn initial_start_at_sign_in(saved: Option<&crate::startup_choice::StartupChoice>) -> bool {
    match saved {
        None => true,
        Some(choice) => choice.start_at_sign_in,
    }
}

pub fn read_startup_choice(
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<Option<crate::startup_choice::StartupChoice>, wefton_foundation::core_error::WeftonError>
{
    match state.store().get(COLLECTION, RECORD_ID)? {
        None => Ok(None),
        Some(record) => decode(&record).map(Some),
    }
}

pub fn persist_startup_choice(
    state: &dyn wefton_state_ports::store::StatePorts,
    choice: &crate::startup_choice::StartupChoice,
) -> Result<crate::startup_choice::StartupChoice, wefton_foundation::core_error::WeftonError> {
    let store = state.store();
    let fields = encode(choice);
    match store.get(COLLECTION, RECORD_ID)? {
        None => {
            let record = InsertRecord {
                id: RECORD_ID.to_string(),
                fields,
            };
            store.insert(COLLECTION, &record)?;
        }
        Some(existing) => {
            let mut replace = |record: &mut StoredRecord| {
                record.fields = fields.clone();
                Ok(None)
            };
            store.update(COLLECTION, RECORD_ID, Some(existing.version), &mut replace)?;
        }
    }
    Ok(*choice)
}

pub fn startup_registration_id(root_key: &str) -> String {
    format!("wefton-startup-{root_key}")
}

pub fn preview_startup_registration(
    registration: &dyn wefton_execution_ports::platform::RegistrationPort,
    request: &wefton_execution_ports::platform::RegistrationPlanRequest,
) -> Result<
    wefton_contracts::platform_recovery_records::RegistrationResult,
    wefton_foundation::core_error::WeftonError,
> {
    refuse_setup_resume(request.setup_resume)?;
    registration.plan(request)
}

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum StartupMessage {
    Enabled,
    Disabled,
    RegistrationFailed,
    ForeignRetained,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StartupApplyResult {
    pub choice: crate::startup_choice::StartupChoice,
    pub registration: Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >,
    pub message: crate::startup_choice::StartupMessage,
}

pub fn apply_confirmed_startup_choice(
    state: &dyn wefton_state_ports::store::StatePorts,
    registration: &dyn wefton_execution_ports::platform::RegistrationPort,
    choice: &crate::startup_choice::StartupChoice,
    request: &wefton_execution_ports::platform::RegistrationApplyRequest,
    claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
) -> Result<crate::startup_choice::StartupApplyResult, wefton_foundation::core_error::WeftonError> {
    refuse_setup_resume(request.setup_resume)?;
    let saved = persist_startup_choice(state, choice)?;
    let (outcome, message) = match registration.apply(request, claim) {
        Ok(result) => match result.status {
            RegistrationStatus::Applied => (Ok(result), StartupMessage::Enabled),
            _ => (Ok(result), StartupMessage::RegistrationFailed),
        },
        Err(error) => (Err(error), StartupMessage::RegistrationFailed),
    };
    Ok(StartupApplyResult {
        choice: saved,
        registration: outcome,
        message,
    })
}

pub fn disable_startup_registration(
    state: &dyn wefton_state_ports::store::StatePorts,
    registration: &dyn wefton_execution_ports::platform::RegistrationPort,
    choice: &crate::startup_choice::StartupChoice,
    request: &wefton_execution_ports::platform::RegistrationDisableRequest,
    claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
) -> Result<crate::startup_choice::StartupApplyResult, wefton_foundation::core_error::WeftonError> {
    refuse_setup_resume(request.setup_resume)?;
    let saved = persist_startup_choice(state, choice)?;
    let (outcome, message) = match registration.disable(request, claim) {
        Ok(result) => match result.status {
            RegistrationStatus::Disabled | RegistrationStatus::Removed => {
                (Ok(result), StartupMessage::Disabled)
            }
            RegistrationStatus::RetainedForeign => (Ok(result), StartupMessage::ForeignRetained),
            _ => (Ok(result), StartupMessage::RegistrationFailed),
        },
        Err(error) => (Err(error), StartupMessage::RegistrationFailed),
    };
    Ok(StartupApplyResult {
        choice: saved,
        registration: outcome,
        message,
    })
}

pub fn startup_message_text(
    message: crate::startup_choice::StartupMessage,
    lang: wefton_setup_rules::i18n::SetupLanguage,
) -> String {
    let text = match (message, lang) {
        (StartupMessage::Enabled, SetupLanguage::En) => "wefton will start when you sign in.",
        (StartupMessage::Enabled, SetupLanguage::ZhTw) => "登入時會自動啟動 wefton。",
        (StartupMessage::Disabled, SetupLanguage::En) => {
            "wefton will not start at sign-in. Work resumes at your next wefton start."
        }
        (StartupMessage::Disabled, SetupLanguage::ZhTw) => {
            "登入時不會自動啟動；下次啟動 wefton 時才會繼續工作。"
        }
        (StartupMessage::RegistrationFailed, SetupLanguage::En) => {
            "Your choice was saved, but sign-in start could not be set up. Retry from setup."
        }
        (StartupMessage::RegistrationFailed, SetupLanguage::ZhTw) => {
            "已儲存你的選擇，但無法設定登入啟動。請在設定中重試。"
        }
        (StartupMessage::ForeignRetained, SetupLanguage::En) => {
            "A sign-in entry not created by wefton was left unchanged."
        }
        (StartupMessage::ForeignRetained, SetupLanguage::ZhTw) => {
            "有一個不是 wefton 建立的登入項目，已保持不變。"
        }
    };
    text.to_string()
}

pub fn startup_off_consequence_text(lang: wefton_setup_rules::i18n::SetupLanguage) -> String {
    match lang {
        SetupLanguage::En => {
            "Off: after a restart, wefton will not start by itself. Work resumes at your next wefton start."
        }
        SetupLanguage::ZhTw => "關閉：重新開機後 wefton 不會自動啟動；下次你啟動 wefton 時才會繼續工作。",
    }
    .to_string()
}

#[derive(Clone)]
pub struct SetupInventory {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    registration: std::sync::Arc<dyn wefton_execution_ports::platform::RegistrationPort>,
}

pub fn setup_inventory(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    registration: std::sync::Arc<dyn wefton_execution_ports::platform::RegistrationPort>,
) -> crate::startup_choice::SetupInventory {
    SetupInventory {
        state,
        registration,
    }
}

impl wefton_feature_ports::setup::SetupService for SetupInventory {
    fn read_setup_sandbox(
        &self,
        _data_dir: Option<&std::path::Path>,
        _cwd: &std::path::Path,
        _explicit: Option<&str>,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(refusal(
            ErrorCode::Unsupported,
            "setup sandbox reading is not available through this inventory",
        ))
    }
    fn confirmed_setup(
        &self,
    ) -> Result<wefton_feature_ports::setup::SetupChoice, wefton_foundation::core_error::WeftonError>
    {
        Err(refusal(
            ErrorCode::Unsupported,
            "confirmed setup is not defined by the cited lines",
        ))
    }
    fn startup_choices(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::setup::SetupChoice>,
        wefton_foundation::core_error::WeftonError,
    > {
        let saved = read_startup_choice(self.state.as_ref())?;
        Ok(saved.map(|_| feature::SetupChoice).into_iter().collect())
    }
    fn installation_records(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::setup::InstallationRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(refusal(
            ErrorCode::Unsupported,
            "installation records are not defined by the cited lines",
        ))
    }
    fn registration_inventory(
        &self,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RegistrationInventoryRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(refusal(
            ErrorCode::Unsupported,
            "registration listing is not available",
        ))
    }
    fn plan(
        &self,
        request: &wefton_feature_ports::setup::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        refuse_setup_resume(request.setup_resume)?;
        self.registration.plan(&plan_request(request))
    }
    fn apply(
        &self,
        request: &wefton_feature_ports::setup::RegistrationApplyRequest,
        claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        refuse_setup_resume(request.setup_resume)?;
        let choice = StartupChoice {
            start_at_sign_in: request.desired_enabled,
            confirmed_choice_revision: request.confirmed_choice_revision,
        };
        persist_startup_choice(self.state.as_ref(), &choice)?;
        self.registration.apply(&apply_request(request), claim)
    }
    fn disable(
        &self,
        request: &wefton_feature_ports::setup::RegistrationDisableRequest,
        claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        refuse_setup_resume(request.setup_resume)?;
        let choice = StartupChoice {
            start_at_sign_in: false,
            confirmed_choice_revision: request.confirmed_choice_revision,
        };
        persist_startup_choice(self.state.as_ref(), &choice)?;
        self.registration.disable(&disable_request(request), claim)
    }
    fn remove(
        &self,
        request: &wefton_feature_ports::setup::RegistrationRemoveRequest,
        claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        refuse_setup_resume(request.setup_resume)?;
        self.registration.remove(&remove_request(request), claim)
    }
}

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let inventory = setup_inventory(state.state.clone(), execution.registration.clone());
    let service = std::sync::Arc::<dyn wefton_feature_ports::setup::SetupService>::from(
        std::boxed::Box::new(inventory)
            as std::boxed::Box<dyn wefton_feature_ports::setup::SetupService>,
    );
    wefton_feature_ports::compose::bind_service(
        services,
        wefton_feature_ports::compose::BoundService::Setup(service),
    )
}

fn decode(record: &StoredRecord) -> Result<StartupChoice, WeftonError> {
    let start = match record.fields.get(FIELD_START) {
        Some(JsonValue::Bool(value)) => *value,
        _ => return Err(malformed()),
    };
    let revision = match record.fields.get(FIELD_REVISION) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
        _ => return Err(malformed()),
    };
    Ok(StartupChoice {
        start_at_sign_in: start,
        confirmed_choice_revision: revision,
    })
}

fn encode(choice: &StartupChoice) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        FIELD_START.to_string(),
        JsonValue::Bool(choice.start_at_sign_in),
    );
    fields.insert(
        FIELD_REVISION.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(choice.confirmed_choice_revision)),
    );
    fields
}

fn malformed() -> WeftonError {
    refusal(
        ErrorCode::IntegrityFailure,
        "the stored startup choice record is malformed",
    )
}

fn refuse_setup_resume(setup_resume: bool) -> Result<(), WeftonError> {
    if setup_resume {
        Err(refusal(ErrorCode::InvalidInput, "setupResume is refused"))
    } else {
        Ok(())
    }
}

fn refusal(code: ErrorCode, message: &str) -> WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn scope(value: &PlatformScope) -> PlatformScope {
    PlatformScope {
        os: value.os.clone(),
        user_identity: value.user_identity.clone(),
        data_dir_identity: value.data_dir_identity.clone(),
        project_id: value.project_id.clone(),
    }
}

fn deadline(value: &PlatformDeadline) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: value.operation_id.clone(),
        phase: value.phase.clone(),
        remaining_ms: value.remaining_ms,
        absolute_not_after_utc: value.absolute_not_after_utc,
        clock_evidence: value.clock_evidence.clone(),
    }
}

fn kind(value: &RegistrationKind) -> RegistrationKind {
    match value {
        RegistrationKind::LogonTask => RegistrationKind::LogonTask,
        RegistrationKind::StartupEntry => RegistrationKind::StartupEntry,
        RegistrationKind::RunEntry => RegistrationKind::RunEntry,
        RegistrationKind::UserUnit => RegistrationKind::UserUnit,
        RegistrationKind::SystemUnit => RegistrationKind::SystemUnit,
        RegistrationKind::LaunchAgent => RegistrationKind::LaunchAgent,
    }
}

fn relaunch(value: &RelaunchAccounting) -> RelaunchAccounting {
    match value {
        RelaunchAccounting::Native => RelaunchAccounting::Native,
        RelaunchAccounting::Ledger => RelaunchAccounting::Ledger,
        RelaunchAccounting::Combined => RelaunchAccounting::Combined,
    }
}

fn plan_request(r: &feature::RegistrationPlanRequest) -> exec::RegistrationPlanRequest {
    exec::RegistrationPlanRequest {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: scope(&r.scope),
        reason_code: r.reason_code.clone(),
        operation_id: r.operation_id.clone(),
        requester_identity: r.requester_identity.clone(),
        deadline: deadline(&r.deadline),
        registration_id: r.registration_id.clone(),
        install_record_id: r.install_record_id.clone(),
        kind: kind(&r.kind),
        os_object_identity: r.os_object_identity.clone(),
        owner_user_or_service_account: r.owner_user_or_service_account.clone(),
        executable_identity: r.executable_identity.clone(),
        argv_template_ref: r.argv_template_ref.clone(),
        working_directory_identity: r.working_directory_identity.clone(),
        active_install_pointer_ref: r.active_install_pointer_ref.clone(),
        restart_policy_ref: r.restart_policy_ref.clone(),
        relaunch_attempt_ledger_ref: r.relaunch_attempt_ledger_ref.clone(),
        relaunch_accounting: relaunch(&r.relaunch_accounting),
        desired_enabled: r.desired_enabled,
        confirmed_choice_revision: r.confirmed_choice_revision,
        setup_resume: r.setup_resume,
        privilege_requirement: r.privilege_requirement.clone(),
    }
}

fn apply_request(r: &feature::RegistrationApplyRequest) -> exec::RegistrationApplyRequest {
    exec::RegistrationApplyRequest {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: scope(&r.scope),
        reason_code: r.reason_code.clone(),
        operation_id: r.operation_id.clone(),
        requester_identity: r.requester_identity.clone(),
        deadline: deadline(&r.deadline),
        registration_id: r.registration_id.clone(),
        install_record_id: r.install_record_id.clone(),
        expected_record_revision: r.expected_record_revision,
        kind: kind(&r.kind),
        os_object_identity: r.os_object_identity.clone(),
        owner_user_or_service_account: r.owner_user_or_service_account.clone(),
        created_by_wefton: r.created_by_wefton,
        executable_identity: r.executable_identity.clone(),
        argv_template_ref: r.argv_template_ref.clone(),
        working_directory_identity: r.working_directory_identity.clone(),
        active_install_pointer_ref: r.active_install_pointer_ref.clone(),
        restart_policy_ref: r.restart_policy_ref.clone(),
        relaunch_attempt_ledger_ref: r.relaunch_attempt_ledger_ref.clone(),
        relaunch_accounting: relaunch(&r.relaunch_accounting),
        desired_enabled: r.desired_enabled,
        confirmed_choice_revision: r.confirmed_choice_revision,
        content_identity: r.content_identity.clone(),
        setup_resume: r.setup_resume,
        privilege_requirement: r.privilege_requirement.clone(),
    }
}

fn disable_request(r: &feature::RegistrationDisableRequest) -> exec::RegistrationDisableRequest {
    exec::RegistrationDisableRequest {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: scope(&r.scope),
        reason_code: r.reason_code.clone(),
        operation_id: r.operation_id.clone(),
        requester_identity: r.requester_identity.clone(),
        deadline: deadline(&r.deadline),
        registration_id: r.registration_id.clone(),
        install_record_id: r.install_record_id.clone(),
        expected_record_revision: r.expected_record_revision,
        kind: kind(&r.kind),
        os_object_identity: r.os_object_identity.clone(),
        owner_user_or_service_account: r.owner_user_or_service_account.clone(),
        executable_identity: r.executable_identity.clone(),
        active_install_pointer_ref: r.active_install_pointer_ref.clone(),
        desired_enabled: r.desired_enabled,
        confirmed_choice_revision: r.confirmed_choice_revision,
        content_identity: r.content_identity.clone(),
        setup_resume: r.setup_resume,
        privilege_requirement: r.privilege_requirement.clone(),
    }
}

fn remove_request(r: &feature::RegistrationRemoveRequest) -> exec::RegistrationRemoveRequest {
    exec::RegistrationRemoveRequest {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: scope(&r.scope),
        reason_code: r.reason_code.clone(),
        operation_id: r.operation_id.clone(),
        requester_identity: r.requester_identity.clone(),
        deadline: deadline(&r.deadline),
        registration_id: r.registration_id.clone(),
        install_record_id: r.install_record_id.clone(),
        expected_record_revision: r.expected_record_revision,
        kind: kind(&r.kind),
        os_object_identity: r.os_object_identity.clone(),
        owner_user_or_service_account: r.owner_user_or_service_account.clone(),
        executable_identity: r.executable_identity.clone(),
        active_install_pointer_ref: r.active_install_pointer_ref.clone(),
        desired_enabled: r.desired_enabled,
        confirmed_choice_revision: r.confirmed_choice_revision,
        content_identity: r.content_identity.clone(),
        setup_resume: r.setup_resume,
        privilege_requirement: r.privilege_requirement.clone(),
        relaunch_attempt_ledger_ref: r.relaunch_attempt_ledger_ref.clone(),
    }
}

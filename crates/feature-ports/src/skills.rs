#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillScope {
    User(String),
    Project(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillProvenance {
    pub origin_identity: String,
    pub source_revision: String,
    pub import_timestamp: std::time::SystemTime,
    pub license_notice_references: Vec<String>,
    pub source_hash: String,
    pub normalized_hash: String,
    pub stripped_field_names: Vec<String>,
    pub registry_revision: String,
    pub decision_reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedContentVersion {
    pub scope: crate::skills::SkillScope,
    pub skill_id: String,
    pub version_hash: String,
    pub provenance: crate::skills::SkillProvenance,
    pub approval_reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCallContext {
    pub principal: String,
    pub scope: crate::skills::SkillScope,
    pub deadline: std::time::SystemTime,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillLanguage {
    En,
    ZhTw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedSkillContext {
    pub actor_role: Option<String>,
    pub duty: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRequest {
    pub project_id: String,
    pub principal: String,
    pub task_text: String,
    pub top_k: usize,
    pub language: crate::skills::SkillLanguage,
    pub deadline: std::time::SystemTime,
    pub candidate_generation: String,
    pub trusted_context: Option<crate::skills::TrustedSkillContext>,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelevanceResult {
    pub skill_id: String,
    pub name: String,
    pub purpose: String,
    pub score: f64,
    pub selected_version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RouteResult {
    pub matches: Vec<crate::skills::RelevanceResult>,
    pub index_text: String,
    pub message: String,
    pub generation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    pub principal: String,
    pub project_id: String,
    pub skill_id: String,
    pub version_hash: String,
    pub relative_resource: String,
    pub continuation_cursor: Option<String>,
    pub token_budget: usize,
    pub deadline: std::time::SystemTime,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadBudgetBasis {
    Tokenizer(String),
    ConservativeBytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPage {
    pub text: String,
    pub budget_basis: crate::skills::ReadBudgetBasis,
    pub bytes_covered: u64,
    pub complete: bool,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingCaseKind {
    Full,
    Targeted,
    Workflow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingCaseSplit {
    Tuning,
    Validation,
    HeldOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingCaseLanguage {
    En,
    ZhTw,
    Mixed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingCase {
    pub case_id: String,
    pub language: crate::skills::RoutingCaseLanguage,
    pub prompt: String,
    pub context: crate::skills::TrustedSkillContext,
    pub candidate_snapshot_fingerprint: String,
    pub kind: crate::skills::RoutingCaseKind,
    pub expected_ids: Option<Vec<String>>,
    pub required_ids: Vec<String>,
    pub forbidden_ids: Vec<String>,
    pub family_id: String,
    pub split: crate::skills::RoutingCaseSplit,
    pub consent_provenance: String,
    pub label_review_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDataset {
    pub manifest_version: String,
    pub catalog_snapshot: String,
    pub cases: Vec<crate::skills::RoutingCase>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPackage;

pub trait SkillService: Send + Sync {
    fn approved_versions(
        &self,
        _context: &crate::skills::SkillCallContext,
    ) -> Result<
        Vec<crate::skills::ApprovedContentVersion>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn route(
        &self,
        _request: &crate::skills::RouteRequest,
    ) -> Result<crate::skills::RouteResult, wefton_foundation::core_error::WeftonError>;
    fn read(
        &self,
        _request: &crate::skills::ReadRequest,
    ) -> Result<crate::skills::SkillPage, wefton_foundation::core_error::WeftonError>;
    fn datasets(
        &self,
        _context: &crate::skills::SkillCallContext,
    ) -> Result<Vec<crate::skills::SkillDataset>, wefton_foundation::core_error::WeftonError>;
    fn package(
        &self,
        _context: &crate::skills::SkillCallContext,
        _skill_id: &str,
    ) -> Result<crate::skills::SkillPackage, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPin {
    pub immutable_repository_revision: String,
    pub cpu_artifact_runtime: String,
    pub tokenizer: String,
    pub pooling_query_recipe: String,
    pub quantization: String,
    pub per_file_sha256: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRecipe {
    pub model_id: String,
    pub dimensions: usize,
}

pub type EphemeralText = String;

pub type EncodedVector = Vec<f32>;

pub trait ArtifactService: Send + Sync {
    fn prepare(
        &self,
        _pin: &crate::skills::ModelPin,
        _context: &crate::skills::SkillCallContext,
    ) -> Result<crate::skills::ArtifactSet, wefton_foundation::core_error::WeftonError>;
}

pub trait EncodingService: Send + Sync {
    fn encode(
        &self,
        _input: &crate::skills::EphemeralText,
        _recipe: &crate::skills::ModelRecipe,
        _context: &crate::skills::SkillCallContext,
    ) -> Result<crate::skills::EncodedVector, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Npu,
    Cpu,
    Gpu,
}

impl DeviceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DeviceKind::Npu => "npu",
            DeviceKind::Cpu => "cpu",
            DeviceKind::Gpu => "gpu",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpuDevice {
    pub path: String,
    pub vendor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDevice {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedDevices {
    pub npus: Vec<crate::skills::NpuDevice>,
    pub gpus: Vec<crate::skills::GpuDevice>,
    pub probe_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceNotice {
    pub cause: String,
    pub text_en: String,
    pub text_zh_hant: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceChoice {
    pub device: crate::skills::DeviceKind,
    pub provider: String,
    pub reason: String,
    pub notice: Option<crate::skills::DeviceNotice>,
}

pub trait ActivitySource: Send + Sync {
    fn last_active(&self) -> Option<std::time::SystemTime>;
}

pub trait EncoderClock: Send + Sync {
    fn now(&self) -> std::time::SystemTime;
}

pub struct ModelPinSources {
    pub per_file_bytes: std::collections::BTreeMap<String, u64>,
    pub per_file_source: std::collections::BTreeMap<String, String>,
}

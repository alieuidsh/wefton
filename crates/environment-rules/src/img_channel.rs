#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationStatus {
    Pass,
    Fail,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationCheckStatus {
    Pass,
    Fail,
    Skipped,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationCheckName {
    Version,
    Flags,
    Extension,
    Usage,
    Login,
    Smoke,
    Models,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationCheck {
    pub name: crate::img_channel::VerificationCheckName,
    pub status: crate::img_channel::VerificationCheckStatus,
    pub detail: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageVerification {
    pub status: crate::img_channel::VerificationStatus,
    pub at: String,
    pub checks: Vec<crate::img_channel::VerificationCheck>,
    pub image_id: Option<String>,
}

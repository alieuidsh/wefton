#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountAccess {
    ReadOnly,
    ReadWrite,
    MaskDirectory,
    MaskFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountPlanEntry {
    pub source: String,
    pub target: String,
    pub access: MountAccess,
    pub alias: Option<String>,
}

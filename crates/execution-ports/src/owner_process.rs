#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerProcessStatus {
    Dead,
    AliveMatch,
    IdentityMismatch,
    Unconfirmed,
}
